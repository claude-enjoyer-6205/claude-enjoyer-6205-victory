//! AMD's FidelityFX API for Direct3D 12, as its loader library exports it:
//! the temporal upscaler (FSR), found and called at run time.
//!
//! The libraries are AMD's own signed ones from the FidelityFX SDK
//! (`amd_fidelityfx_loader_dx12.dll` and `amd_fidelityfx_upscaler_dx12.dll`,
//! redistributable in binary form under the SDK's licence); they are not
//! part of this source. They are looked for in the folder
//! `VICTORY_FSR_DIR` names, else in `fsr` next to the program. Without
//! them nothing here does anything.
//!
//! The structures are the SDK's (`ffx_api.h`, `dx12/ffx_api_dx12.h`,
//! `ffx_upscale.h`, version 4.1.2 of the upscaler), written out again.
//! Frame generation's, from the same SDK, are in [`crate::framegen`]; its
//! library (`amd_fidelityfx_framegeneration_dx12.dll`) is loaded from the
//! same folder when it is there.

use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

#[repr(C)]
pub struct Header {
    pub ty: u64,
    pub next: *mut Header,
}

const QUERY_GET_VERSIONS: u64 = 4;
const OVERRIDE_VERSION: u64 = 5;
pub(crate) const QUERY_GET_PROVIDER_VERSION: u64 = 6;
pub(crate) const CREATE_BACKEND_DX12: u64 = 0x02;
const EFFECT_UPSCALE: u64 = 0x0001_0000;
const CREATE_UPSCALE: u64 = EFFECT_UPSCALE;
const DISPATCH_UPSCALE: u64 = EFFECT_UPSCALE | 0x01;
const CREATE_UPSCALE_VERSION: u64 = EFFECT_UPSCALE | 0x0b;
/// The upscaler version these structures are of: 4.1.2.
const UPSCALER_VERSION: u32 = 4 << 22 | 1 << 12 | 2;

/// Flags of a context (`FfxApiCreateContextUpscaleFlags`).
const AUTO_EXPOSURE: u32 = 1 << 5;
const NON_LINEAR_COLORSPACE: u32 = 1 << 8;

/// Flags of a dispatch.
const NON_LINEAR_COLOR_SRGB: u32 = 1 << 1;

/// States of a resource handed over (`FfxApiResourceState`).
pub(crate) const STATE_UNORDERED_ACCESS: u32 = 1 << 1;
pub(crate) const STATE_COMPUTE_READ: u32 = 1 << 2;
pub(crate) const STATE_PIXEL_READ: u32 = 1 << 3;

#[repr(C)]
struct QueryGetVersions {
    header: Header,
    create_desc_type: u64,
    device: *mut c_void,
    output_count: *mut u64,
    version_ids: *mut u64,
    version_names: *mut *const c_char,
}

#[repr(C)]
struct OverrideVersion {
    header: Header,
    version_id: u64,
}

#[repr(C)]
pub(crate) struct QueryGetProviderVersion {
    pub(crate) header: Header,
    pub(crate) version_id: u64,
    pub(crate) version_name: *const c_char,
}

#[repr(C)]
pub(crate) struct CreateBackendDx12 {
    pub(crate) header: Header,
    pub(crate) device: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Size {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
struct CreateUpscale {
    header: Header,
    flags: u32,
    max_render_size: Size,
    max_upscale_size: Size,
    message: Option<extern "C" fn(u32, *const u16)>,
}

#[repr(C)]
struct CreateUpscaleVersion {
    header: Header,
    version: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ResourceDescription {
    ty: u32,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    mip_count: u32,
    flags: u32,
    usage: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Resource {
    resource: *mut c_void,
    description: ResourceDescription,
    state: u32,
}

impl Resource {
    pub(crate) const NONE: Resource = Resource {
        resource: std::ptr::null_mut(),
        description: ResourceDescription { ty: 0, format: 0, width: 0, height: 0, depth: 0, mip_count: 0, flags: 0, usage: 0 },
        state: 0,
    };

    /// The resource named, as a caller of the API set it.
    pub(crate) fn raw(&self) -> *mut c_void {
        self.resource
    }

    /// `texture` in `state` (one of the `STATE_` numbers), as the SDK's
    /// `ffxApiGetResourceDX12` describes a 2D texture.
    pub(crate) fn of(texture: &ID3D12Resource, state: u32) -> Resource {
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        let mut usage = match desc.Format {
            DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_D32_FLOAT => 1 << 2,
            DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => 1 << 2 | 1 << 5,
            _ => 0,
        };
        if desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) {
            usage |= 1 << 1;
        }
        Resource {
            resource: texture.as_raw(),
            description: ResourceDescription {
                ty: 2,
                format: surface_format(desc.Format),
                width: desc.Width as u32,
                height: desc.Height,
                depth: u32::from(desc.DepthOrArraySize),
                mip_count: u32::from(desc.MipLevels),
                flags: 0,
                usage,
            },
            state,
        }
    }
}

/// `FfxApiSurfaceFormat` of a format (`ffxApiGetSurfaceFormatDX12`), for
/// the formats a frame's colour, depth and motion come in; 0 is unknown.
pub(crate) fn surface_format(format: DXGI_FORMAT) -> u32 {
    match format {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => 1,
        DXGI_FORMAT_R32G32B32A32_FLOAT => 3,
        DXGI_FORMAT_R16G16B16A16_FLOAT => 4,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => 30,
        DXGI_FORMAT_R32G32_FLOAT => 6,
        DXGI_FORMAT_R32G32_TYPELESS => 31,
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS => 28,
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24_UNORM_X8_TYPELESS => 8,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => 9,
        DXGI_FORMAT_R8G8B8A8_UNORM => 10,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => 12,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => 13,
        DXGI_FORMAT_B8G8R8A8_UNORM => 14,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => 15,
        DXGI_FORMAT_R11G11B10_FLOAT => 16,
        DXGI_FORMAT_R10G10B10A2_UNORM => 17,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => 32,
        DXGI_FORMAT_R16G16_FLOAT => 18,
        DXGI_FORMAT_R16G16_TYPELESS => 33,
        DXGI_FORMAT_R16_FLOAT => 21,
        DXGI_FORMAT_R16_TYPELESS => 34,
        DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_UNORM => 23,
        DXGI_FORMAT_R32_TYPELESS => 37,
        DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT => 28,
        _ => 0,
    }
}

/// One frame for the upscaler (`ffxDispatchDescUpscale`).
#[repr(C)]
pub(crate) struct DispatchUpscale {
    pub header: Header,
    pub command_list: *mut c_void,
    pub color: Resource,
    pub depth: Resource,
    pub motion_vectors: Resource,
    pub exposure: Resource,
    pub reactive: Resource,
    pub transparency_and_composition: Resource,
    pub output: Resource,
    pub jitter_offset: [f32; 2],
    pub motion_vector_scale: [f32; 2],
    pub render_size: Size,
    pub upscale_size: Size,
    pub enable_sharpening: bool,
    pub sharpness: f32,
    /// Milliseconds.
    pub frame_time_delta: f32,
    pub pre_exposure: f32,
    pub reset: bool,
    pub camera_near: f32,
    pub camera_far: f32,
    /// Radians.
    pub camera_fov_angle_vertical: f32,
    pub view_space_to_meters_factor: f32,
    pub flags: u32,
}

const _: () = {
    assert!(size_of::<Resource>() == 48);
    assert!(size_of::<CreateUpscale>() == 48);
    assert!(size_of::<DispatchUpscale>() == 432);
    assert!(std::mem::offset_of!(DispatchUpscale, jitter_offset) == 360);
    assert!(std::mem::offset_of!(DispatchUpscale, enable_sharpening) == 392);
    assert!(std::mem::offset_of!(DispatchUpscale, reset) == 408);
    assert!(std::mem::offset_of!(DispatchUpscale, flags) == 428);
};

impl DispatchUpscale {
    /// A frame with nothing in it yet.
    fn new() -> Self {
        DispatchUpscale {
            header: Header { ty: DISPATCH_UPSCALE, next: std::ptr::null_mut() },
            command_list: std::ptr::null_mut(),
            color: Resource::NONE,
            depth: Resource::NONE,
            motion_vectors: Resource::NONE,
            exposure: Resource::NONE,
            reactive: Resource::NONE,
            transparency_and_composition: Resource::NONE,
            output: Resource::NONE,
            jitter_offset: [0.0; 2],
            motion_vector_scale: [1.0; 2],
            render_size: Size::default(),
            upscale_size: Size::default(),
            enable_sharpening: false,
            sharpness: 0.0,
            frame_time_delta: 16.6,
            pre_exposure: 1.0,
            reset: false,
            camera_near: 0.1,
            camera_far: 10_000.0,
            camera_fov_angle_vertical: 0.9,
            view_space_to_meters_factor: 1.0,
            flags: 0,
        }
    }
}

type Code = u32;

/// The loader's five functions.
pub(crate) struct Api {
    pub(crate) create: unsafe extern "C" fn(*mut *mut c_void, *mut Header, *const c_void) -> Code,
    pub(crate) destroy: unsafe extern "C" fn(*mut *mut c_void, *const c_void) -> Code,
    pub(crate) configure: unsafe extern "C" fn(*mut *mut c_void, *const Header) -> Code,
    pub(crate) query: unsafe extern "C" fn(*mut *mut c_void, *mut Header) -> Code,
    pub(crate) dispatch: unsafe extern "C" fn(*mut *mut c_void, *const Header) -> Code,
    /// Whether AMD's frame-generation library is there and loaded
    /// (`amd_fidelityfx_framegeneration_dx12.dll`, [`crate::framegen`]).
    pub(crate) framegen: bool,
}

/// The libraries' file names: the loader, the upscaler and frame
/// generation (the last one not needed for the upscaler).
pub(crate) const LIBRARIES: [&str; 3] =
    ["amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_upscaler_dx12.dll", "amd_fidelityfx_framegeneration_dx12.dll"];

/// The folder the libraries are looked for in.
pub(crate) fn folder() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("VICTORY_FSR_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    Some(std::env::current_exe().ok()?.parent()?.join("fsr"))
}

/// The loader, once looked for. `None`: the libraries are not there, or
/// do not load.
pub(crate) fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        use windows::core::{HSTRING, PCSTR, s};
        let dir = folder()?;
        let [loader, upscaler, framegen] = LIBRARIES.map(|name| dir.join(name));
        if !loader.is_file() || !upscaler.is_file() {
            tracing::info!(folder = %dir.display(), "no FidelityFX libraries: FSR 4 is not there to use");
            return None;
        }
        // SAFETY: libraries the user put there to be loaded; the names are
        // the loader's exports, with the signatures of its header.
        unsafe {
            // The loader asks for the upscaler by its bare name: loaded
            // first by its path, it is found as a module already there.
            if let Err(e) = LoadLibraryW(&HSTRING::from(upscaler.as_os_str())) {
                tracing::warn!(error = %e, "the FidelityFX upscaler library does not load");
                return None;
            }
            // The frame-generation library likewise, if it is there; without
            // it the upscaler still runs.
            let framegen = framegen.is_file()
                && match LoadLibraryW(&HSTRING::from(framegen.as_os_str())) {
                    Ok(_) => true,
                    Err(e) => {
                        tracing::warn!(error = %e, "the FidelityFX frame-generation library does not load");
                        false
                    }
                };
            let module = match LoadLibraryW(&HSTRING::from(loader.as_os_str())) {
                Ok(module) => module,
                Err(e) => {
                    tracing::warn!(error = %e, "the FidelityFX loader library does not load");
                    return None;
                }
            };
            let find = |name: PCSTR| GetProcAddress(module, name);
            Some(Api {
                create: std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(find(s!("ffxCreateContext"))?),
                destroy: std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(find(s!("ffxDestroyContext"))?),
                query: std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(find(s!("ffxQuery"))?),
                configure: std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(find(s!("ffxConfigure"))?),
                dispatch: std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(find(s!("ffxDispatch"))?),
                framegen,
            })
        }
    })
    .as_ref()
}

/// What the library has to say, into the log.
pub(crate) extern "C" fn message(kind: u32, text: *const u16) {
    if text.is_null() {
        return;
    }
    // SAFETY: a NUL-terminated wide string of the library's.
    let text = unsafe {
        let mut len = 0;
        while *text.add(len) != 0 && len < 4096 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    };
    if kind == 0 {
        tracing::warn!("FidelityFX: {text}");
    } else {
        tracing::info!("FidelityFX: {text}");
    }
}

impl Api {
    /// The upscaler versions the library offers on `device`: id and name,
    /// the one it would pick first.
    pub(crate) fn versions(&self, device: &ID3D12Device) -> Vec<(u64, String)> {
        let mut count = 0u64;
        let mut query = QueryGetVersions {
            header: Header { ty: QUERY_GET_VERSIONS, next: std::ptr::null_mut() },
            create_desc_type: CREATE_UPSCALE,
            device: device.as_raw(),
            output_count: &mut count,
            version_ids: std::ptr::null_mut(),
            version_names: std::ptr::null_mut(),
        };
        // SAFETY: the query's structure, with its count first and then
        // arrays of that many.
        unsafe {
            if (self.query)(std::ptr::null_mut(), &mut query.header) != 0 || count == 0 {
                return Vec::new();
            }
            let mut ids = vec![0u64; count as usize];
            let mut names = vec![std::ptr::null::<c_char>(); count as usize];
            query.version_ids = ids.as_mut_ptr();
            query.version_names = names.as_mut_ptr();
            if (self.query)(std::ptr::null_mut(), &mut query.header) != 0 {
                return Vec::new();
            }
            ids.into_iter()
                .zip(names)
                .take(count as usize)
                .map(|(id, name)| {
                    let name = if name.is_null() { String::new() } else { CStr::from_ptr(name).to_string_lossy().into_owned() };
                    (id, name)
                })
                .collect()
        }
    }

    /// An upscaler from frames of at most `render` to `display`, with
    /// `flags`; `version` picks one of [`Self::versions`]. With it, the
    /// name of the version that runs.
    pub(crate) fn upscaler(
        &'static self,
        device: &ID3D12Device,
        render: Size,
        display: Size,
        flags: u32,
        version: Option<u64>,
    ) -> Result<(Upscaler, String), Code> {
        let mut pick = OverrideVersion {
            header: Header { ty: OVERRIDE_VERSION, next: std::ptr::null_mut() },
            version_id: version.unwrap_or(0),
        };
        let mut built_for = CreateUpscaleVersion {
            header: Header { ty: CREATE_UPSCALE_VERSION, next: std::ptr::null_mut() },
            version: UPSCALER_VERSION,
        };
        if version.is_some() {
            built_for.header.next = &mut pick.header;
        }
        let mut backend = CreateBackendDx12 {
            header: Header { ty: CREATE_BACKEND_DX12, next: &mut built_for.header },
            device: device.as_raw(),
        };
        let mut create = CreateUpscale {
            header: Header { ty: CREATE_UPSCALE, next: &mut backend.header },
            flags,
            max_render_size: render,
            max_upscale_size: display,
            message: Some(message),
        };
        let mut context = std::ptr::null_mut();
        // SAFETY: the chain of structures lives through the call.
        let code = unsafe { (self.create)(&mut context, &mut create.header, std::ptr::null()) };
        if code != 0 || context.is_null() {
            return Err(code);
        }
        let mut upscaler = Upscaler { api: self, context };
        let name = upscaler.provider().unwrap_or_default();
        Ok((upscaler, name))
    }
}

/// A made upscaler.
pub(crate) struct Upscaler {
    api: &'static Api,
    context: *mut c_void,
}

// SAFETY: the context is used by one thread at a time (the presenter's
// lock), which the library allows.
unsafe impl Send for Upscaler {}

impl Upscaler {
    /// The name of the version that runs (`4.1.2` and the like).
    pub(crate) fn provider(&mut self) -> Option<String> {
        let mut query = QueryGetProviderVersion {
            header: Header { ty: QUERY_GET_PROVIDER_VERSION, next: std::ptr::null_mut() },
            version_id: 0,
            version_name: std::ptr::null(),
        };
        // SAFETY: our context and the query's structure.
        unsafe {
            if (self.api.query)(&mut self.context, &mut query.header) != 0 || query.version_name.is_null() {
                return None;
            }
            Some(CStr::from_ptr(query.version_name).to_string_lossy().into_owned())
        }
    }

    /// A question of the API's about this upscaler, answered in `desc`.
    ///
    /// # Safety
    /// `desc` is a query structure of the API's.
    pub(crate) unsafe fn query(&mut self, desc: *mut Header) -> Code {
        // SAFETY: our context; the caller's structure.
        unsafe { (self.api.query)(&mut self.context, desc) }
    }

    /// Records a dispatch of the API's other than a frame's upscaling.
    ///
    /// # Safety
    /// `desc` is a dispatch structure of the API's naming live resources
    /// and an open command list.
    pub(crate) unsafe fn dispatch_raw(&mut self, desc: *const Header) -> Code {
        // SAFETY: our context; the caller's structure.
        unsafe { (self.api.dispatch)(&mut self.context, desc) }
    }

    /// Records one frame's upscaling into the frame's command list.
    pub(crate) fn dispatch(&mut self, frame: &DispatchUpscale) -> Result<(), Code> {
        // SAFETY: our context; the frame names live resources and an open
        // command list.
        match unsafe { (self.api.dispatch)(&mut self.context, &frame.header) } {
            0 => Ok(()),
            code => Err(code),
        }
    }
}

impl Drop for Upscaler {
    fn drop(&mut self) {
        // SAFETY: our context, not used after this.
        unsafe { (self.api.destroy)(&mut self.context, std::ptr::null()) };
    }
}

/// Frames made up for an upscaler, without a title: a grey picture (with a
/// white bar that moves, when asked), a flat depth and no motion, at
/// `render`, upscaled to `display` and waited for, on a queue of its own
/// or on the one given (where its work is to be in order with other work
/// on that queue). For the test below and `crate::fsrcheck`.
pub(crate) struct StandIn {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    sent: u64,
    /// Render-target views of the colour, the depth and the motion.
    views: ID3D12DescriptorHeap,
    /// Two timestamps around each frame's upscaling, and where they are
    /// read; the queue's timestamp ticks a second (0: not known).
    stamps: Option<(ID3D12QueryHeap, ID3D12Resource)>,
    ticks: u64,
    /// The upscaler's inputs, read by compute programs between frames
    /// ([`STAND_IN_READ`]).
    pub(crate) color: ID3D12Resource,
    pub(crate) depth: ID3D12Resource,
    pub(crate) motion: ID3D12Resource,
    /// Its output, R8G8B8A8, in unordered access between frames
    /// ([`STAND_IN_WRITE`]).
    pub(crate) output: ID3D12Resource,
    pub(crate) render: Size,
    pub(crate) display: Size,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for StandIn {}

/// How long a stand-in frame took: from sending it to the card until it
/// was done, and on the card between the timestamps around the upscaler's
/// work (if the queue has timestamps); microseconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timed {
    pub(crate) wall_us: u64,
    pub(crate) gpu_us: Option<u64>,
}

const GREY: [f32; 4] = [0.5, 0.5, 0.5, 1.0];
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const FLAT_DEPTH: [f32; 4] = [0.5, 0.0, 0.0, 0.0];
const STILL: [f32; 4] = [0.0; 4];
/// The stand-in inputs' state between frames, and the output's.
pub(crate) const STAND_IN_READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
pub(crate) const STAND_IN_WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

/// A pointer to `r` for a structure that names it without a reference of
/// its own (never released through it).
///
/// # Safety
/// `r` outlives the structure's use.
unsafe fn borrowed(r: &ID3D12Resource) -> std::mem::ManuallyDrop<Option<ID3D12Resource>> {
    // SAFETY: the same pointer, wrapped so that it is never released.
    unsafe { std::mem::transmute_copy::<ID3D12Resource, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(r) }
}

impl StandIn {
    /// The textures on `device`, the inputs cleared; the frames run on
    /// `queue` (a direct queue of `device`'s), else on a queue of their own.
    pub(crate) fn new(device: &ID3D12Device, queue: Option<&ID3D12CommandQueue>, render: Size, display: Size) -> windows::core::Result<StandIn> {
        use crate::host::transition;
        const RTV: D3D12_DESCRIPTOR_HEAP_TYPE = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
        // SAFETY: plain object creation and use on the caller's device.
        unsafe {
            let queue: ID3D12CommandQueue = match queue {
                Some(queue) => queue.clone(),
                None => device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?,
            };
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let texture = |size: Size, format: DXGI_FORMAT, flags, state, clear: Option<[f32; 4]>| -> windows::core::Result<ID3D12Resource> {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(size.width),
                    Height: size.height,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: flags,
                    ..Default::default()
                };
                let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                let clear = clear.map(|c| D3D12_CLEAR_VALUE { Format: format, Anonymous: D3D12_CLEAR_VALUE_0 { Color: c } });
                let mut made: Option<ID3D12Resource> = None;
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, clear.as_ref().map(std::ptr::from_ref), &mut made)?;
                made.ok_or_else(windows::core::Error::empty)
            };
            let target = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
            let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
            let color = texture(render, DXGI_FORMAT_R8G8B8A8_UNORM, target, rt, Some(GREY))?;
            let depth = texture(render, DXGI_FORMAT_R32_FLOAT, target, rt, Some(FLAT_DEPTH))?;
            let motion = texture(render, DXGI_FORMAT_R16G16_FLOAT, target, rt, Some(STILL))?;
            let output = texture(display, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, STAND_IN_WRITE, None)?;
            let views: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: RTV, NumDescriptors: 3, ..Default::default() })?;
            let step = device.GetDescriptorHandleIncrementSize(RTV) as usize;
            let first = views.GetCPUDescriptorHandleForHeapStart();
            for (i, (t, c)) in [(&color, GREY), (&depth, FLAT_DEPTH), (&motion, STILL)].into_iter().enumerate() {
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first.ptr + i * step };
                device.CreateRenderTargetView(t, None, at);
                list.ClearRenderTargetView(at, &c, None);
                list.ResourceBarrier(&[transition(t, rt, STAND_IN_READ)]);
            }
            // Timestamps where the queue has them; without, frames are timed
            // from the CPU alone.
            let ticks = queue.GetTimestampFrequency().unwrap_or(0);
            let stamps = (|| -> windows::core::Result<(ID3D12QueryHeap, ID3D12Resource)> {
                let mut heap: Option<ID3D12QueryHeap> = None;
                device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut heap)?;
                let mut back: Option<ID3D12Resource> = None;
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: 16,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut back,
                )?;
                Ok((heap.ok_or_else(windows::core::Error::empty)?, back.ok_or_else(windows::core::Error::empty)?))
            })()
            .ok()
            .filter(|_| ticks > 0);
            let mut made = StandIn {
                device: device.clone(),
                queue,
                allocator,
                list,
                fence,
                sent: 0,
                views,
                stamps,
                ticks,
                color,
                depth,
                motion,
                output,
                render,
                display,
            };
            made.run()?;
            Ok(made)
        }
    }

    /// An upscaler for these frames (auto exposure, sRGB-like colour):
    /// the library's first choice, or the version `version` names (one of
    /// [`Api::versions`]); with the name of the version that runs.
    pub(crate) fn upscaler(&self, api: &'static Api, version: Option<u64>) -> Result<(Upscaler, String), Code> {
        api.upscaler(&self.device, self.render, self.display, AUTO_EXPOSURE | NON_LINEAR_COLORSPACE, version)
    }

    /// Sends what the list holds and waits for it (at most ten seconds);
    /// the list open again.
    fn run(&mut self) -> windows::core::Result<()> {
        // SAFETY: our list, queue and fence; nothing else records into them.
        unsafe {
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent)?;
            let began = std::time::Instant::now();
            // (A removed device reads as done: its fence is all ones.)
            while self.fence.GetCompletedValue() < self.sent {
                if began.elapsed() > std::time::Duration::from_secs(10) {
                    return Err(windows::core::Error::new(windows::Win32::Foundation::E_FAIL, "the card did not finish in ten seconds"));
                }
                std::thread::sleep(std::time::Duration::from_micros(100));
            }
            self.device.GetDeviceRemovedReason()?;
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
        }
        Ok(())
    }

    /// Frame `n` through `upscaler` (the first one, 0, a reset), the white
    /// bar moved along first if `bar`; how long it took.
    pub(crate) fn frame(&mut self, upscaler: &mut Upscaler, n: u32, bar: bool) -> Result<Timed, String> {
        use crate::host::transition;
        // SAFETY: our open list and textures, in the states named.
        unsafe {
            if bar {
                let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
                let at = self.views.GetCPUDescriptorHandleForHeapStart();
                let width = self.render.width.max(64) as i32;
                let x = (n as i32).wrapping_mul(12).rem_euclid(width - 32);
                let rect = windows::Win32::Foundation::RECT { left: x, top: 0, right: x + 32, bottom: self.render.height as i32 };
                self.list.ResourceBarrier(&[transition(&self.color, STAND_IN_READ, rt)]);
                self.list.ClearRenderTargetView(at, &GREY, None);
                self.list.ClearRenderTargetView(at, &WHITE, Some(&[rect]));
                self.list.ResourceBarrier(&[transition(&self.color, rt, STAND_IN_READ)]);
            }
            if let Some((heap, _)) = &self.stamps {
                self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            }
        }
        let mut frame = DispatchUpscale::new();
        frame.command_list = self.list.as_raw();
        frame.color = Resource::of(&self.color, STATE_COMPUTE_READ);
        frame.depth = Resource::of(&self.depth, STATE_COMPUTE_READ);
        frame.motion_vectors = Resource::of(&self.motion, STATE_COMPUTE_READ);
        frame.output = Resource::of(&self.output, STATE_UNORDERED_ACCESS);
        frame.render_size = self.render;
        frame.upscale_size = self.display;
        frame.jitter_offset = Self::jitter(n);
        frame.reset = n == 0;
        frame.flags = NON_LINEAR_COLOR_SRGB;
        if let Err(code) = upscaler.dispatch(&frame) {
            // (What the list holds is run, so that it is open again.)
            let _ = self.run();
            return Err(format!("the upscaler's dispatch failed (code {code})"));
        }
        if let Some((heap, back)) = &self.stamps {
            // SAFETY: our open list, query heap and read-back buffer.
            unsafe {
                self.list.EndQuery(heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                self.list.ResolveQueryData(heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, back, 0);
            }
        }
        let began = std::time::Instant::now();
        self.run().map_err(|e| format!("the frame did not run: {e}"))?;
        let wall_us = began.elapsed().as_micros() as u64;
        Ok(Timed { wall_us, gpu_us: self.read_stamps() })
    }

    /// The camera's jitter for frame `n`, in render pixels.
    pub(crate) fn jitter(n: u32) -> [f32; 2] {
        [((n % 4) as f32 - 1.5) * 0.25, ((n % 3) as f32 - 1.0) * 0.3]
    }

    /// The card's microseconds between the last frame's two timestamps.
    fn read_stamps(&self) -> Option<u64> {
        let (_, back) = self.stamps.as_ref()?;
        let mut data: *mut c_void = std::ptr::null_mut();
        // SAFETY: a read-back buffer the finished list resolved two
        // timestamps into.
        unsafe {
            back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 16 }), Some(&mut data)).ok()?;
            let read = (!data.is_null()).then(|| {
                let at = data.cast::<u64>();
                (at.read_unaligned(), at.add(1).read_unaligned())
            });
            back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            let (a, b) = read?;
            (b > a).then(|| (b - a) * 1_000_000 / self.ticks)
        }
    }

    /// Four pixels from the middle of the output, as bytes (R8G8B8A8).
    pub(crate) fn middle(&mut self) -> windows::core::Result<[u8; 16]> {
        use crate::host::transition;
        // SAFETY: plain object creation and use; our open list and
        // textures, the output back in its state afterwards.
        unsafe {
            let mut back: Option<ID3D12Resource> = None;
            self.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: 256,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut back,
            )?;
            let back = back.ok_or_else(windows::core::Error::empty)?;
            let copy_source = D3D12_RESOURCE_STATE_COPY_SOURCE;
            self.list.ResourceBarrier(&[transition(&self.output, STAND_IN_WRITE, copy_source)]);
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: borrowed(&self.output),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let into = D3D12_TEXTURE_COPY_LOCATION {
                pResource: borrowed(&back),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: 4, Height: 1, Depth: 1, RowPitch: 256 },
                    },
                },
            };
            let (x, y) = ((self.display.width / 2).saturating_sub(2), self.display.height / 2);
            let middle = D3D12_BOX { left: x, top: y, front: 0, right: x + 4, bottom: y + 1, back: 1 };
            self.list.CopyTextureRegion(&into, 0, 0, 0, &from, Some(&middle));
            self.list.ResourceBarrier(&[transition(&self.output, copy_source, STAND_IN_WRITE)]);
            self.run()?;
            let mut data: *mut c_void = std::ptr::null_mut();
            back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 16 }), Some(&mut data))?;
            let mut pixels = [0u8; 16];
            if !data.is_null() {
                pixels.copy_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), 16));
            }
            back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            Ok(pixels)
        }
    }
}

/// Whether the middle of a stand-in output ([`StandIn::middle`]) is the
/// grey that went in, give or take a little.
pub(crate) fn still_grey(pixels: &[u8; 16]) -> bool {
    pixels.chunks(4).all(|p| p[..3].iter().all(|&v| (120..=136).contains(&v)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the libraries there (`VICTORY_FSR_DIR`): what they offer on
    /// this machine's card, and whether the newest one starts. Says so
    /// and passes without them.
    #[test]
    fn the_library_lists_its_upscalers_and_makes_one() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        let Some(api) = api() else {
            eprintln!("no FidelityFX libraries: nothing tested");
            return;
        };
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("no device: nothing tested");
            return;
        }
        let device = device.unwrap();
        let versions = api.versions(&device);
        eprintln!("upscaler versions: {versions:x?}");
        assert!(!versions.is_empty());
        let (render, display) = (Size { width: 1920, height: 1080 }, Size { width: 3840, height: 2160 });
        let mut stand_in = StandIn::new(&device, None, render, display).expect("the stand-in textures");
        for (id, name) in &versions {
            match stand_in.upscaler(api, Some(*id)) {
                Ok((_, runs)) => eprintln!("version {name}: made, runs as {runs}"),
                Err(code) => eprintln!("version {name}: not made, code {code}"),
            }
        }
        let (mut upscaler, runs) = stand_in.upscaler(api, None).expect("the default upscaler");
        eprintln!("default: runs as {runs}");
        // Frames through it: a grey picture that does not move.
        let times: Vec<Timed> = (0..12).map(|n| stand_in.frame(&mut upscaler, n, false).expect("a frame through the upscaler")).collect();
        eprintln!("12 frames 1920x1080 to 3840x2160 (first ones build pipelines): {times:?}");
        // SAFETY: a plain query.
        assert!(unsafe { device.GetDeviceRemovedReason() }.is_ok(), "the device was lost");
        // The middle of the output: grey still.
        let pixels = stand_in.middle().expect("the output's middle read back");
        eprintln!("the output's middle: {pixels:?}");
        assert!(still_grey(&pixels), "{pixels:?}");
    }
}
