//! The settings menu (`victory_settings::menu`) over the frame being shown.
//!
//! The menu's picture is kept in an upload buffer in the swap chain's own
//! format and copied onto the back buffer after the title's frame, with the
//! list that copied the frame: no pipeline, no shader, no render target
//! view. The buffer is written again only when the picture changes, and
//! nothing here runs while the menu is closed.
//!
//! shortcut: the menu is opaque, and is seen at the title's own frame rate
//! (a change shows with the next frame the title presents).

use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::Host;

/// A buffer rows must start at multiples of (the API's rule for copies).
const PITCH_ALIGNMENT: usize = 256;

struct Sheet {
    buffer: ID3D12Resource,
    data: *mut u8,
    /// The frame it was made for, and the format its values are of.
    frame: (u32, u32, DXGI_FORMAT, DXGI_FORMAT),
    /// The picture in it: revision, width, height.
    holds: (u64, usize, usize),
    bytes: usize,
}

// SAFETY: the pointer is the buffer's own mapping, used under the lock.
unsafe impl Send for Sheet {}

/// The buffer, and earlier ones: a present sent ahead may still name one.
static SHEET: Mutex<(Option<Sheet>, Vec<ID3D12Resource>)> = Mutex::new((None, Vec::new()));

/// Bytes a pixel of the swap chain formats (`host::swap_format`).
fn pixel_bytes(format: DXGI_FORMAT) -> Option<usize> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM => Some(4),
        DXGI_FORMAT_R16G16B16A16_FLOAT => Some(8),
        _ => None,
    }
}

/// A number from 0 to 1 as a 16-bit float.
fn half(v: f32) -> u16 {
    let bits = v.clamp(0.0, 1.0).to_bits();
    let exponent = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    let mantissa = bits & 0x7F_FFFF;
    if exponent <= 0 {
        // Below 2^-14: nothing a colour of ours needs but zero.
        0
    } else {
        ((exponent as u32) << 10 | mantissa >> 13) as u16
    }
}

/// The sRGB colour `rgb` as a pixel of `format` (the first `pixel_bytes`).
fn pixel(rgb: [u8; 3], format: DXGI_FORMAT) -> [u8; 8] {
    let [r, g, b] = rgb;
    let mut out = [0u8; 8];
    match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => out[..4].copy_from_slice(&[b, g, r, 255]),
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let ten = |v: u8| u32::from(v) * 1023 / 255;
            out[..4].copy_from_slice(&(ten(r) | ten(g) << 10 | ten(b) << 20 | 3 << 30).to_le_bytes());
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            // Linear light, as a floating-point swap chain takes it.
            let linear = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            for (at, v) in [linear(r), linear(g), linear(b), 1.0].into_iter().enumerate() {
                out[at * 2..at * 2 + 2].copy_from_slice(&half(v).to_le_bytes());
            }
        }
        _ => out[..4].copy_from_slice(&[r, g, b, 255]),
    }
    out
}

/// [`pixel`] for a texture of `format` whose values are those of a frame
/// in `shown_as`: the interface's own texture under frame generation
/// (`crate::framegen`), a floating-point one that holds the values of a
/// swap chain of another format as they are (not in linear light).
fn pixel_as(rgb: [u8; 3], format: DXGI_FORMAT, shown_as: DXGI_FORMAT) -> [u8; 8] {
    if format != DXGI_FORMAT_R16G16B16A16_FLOAT || shown_as == format {
        return pixel(rgb, format);
    }
    let mut out = [0u8; 8];
    for (at, v) in [rgb[0], rgb[1], rgb[2], 255].into_iter().enumerate() {
        out[at * 2..at * 2 + 2].copy_from_slice(&half(f32::from(v) / 255.0).to_le_bytes());
    }
    out
}

/// Bytes from one row's start to the next for rows of `width` pixels.
fn pitch(width: usize, pixel: usize) -> usize {
    (width * pixel).next_multiple_of(PITCH_ALIGNMENT)
}

impl Host {
    /// Copies the menu, if it is open, onto `back`: the back buffer of a
    /// frame `width` by `height` in `format`, a copy destination in `list`,
    /// whose values are those of a swap chain in `shown_as` ([`pixel_as`]).
    pub(crate) fn draw_menu(
        &self,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        (width, height, format): (u32, u32, DXGI_FORMAT),
        shown_as: DXGI_FORMAT,
    ) {
        let Some(picture) = victory_settings::menu::picture(width as usize, height as usize) else {
            return;
        };
        let Some(bytes_a_pixel) = pixel_bytes(format) else {
            return;
        };
        let row = pitch(picture.width, bytes_a_pixel);
        let needed = row * picture.height;
        let mut guard = SHEET.lock().unwrap_or_else(|e| e.into_inner());
        let (sheet, retired) = &mut *guard;
        if sheet.as_ref().is_none_or(|s| s.frame != (width, height, format, shown_as) || s.bytes < needed) {
            let Some((buffer, data)) = self.upload_buffer(needed as u64) else {
                return;
            };
            if let Some(old) = sheet.replace(Sheet { buffer, data, frame: (width, height, format, shown_as), holds: (0, 0, 0), bytes: needed }) {
                retired.push(old.buffer);
                // (A resize settles every list in the air first: the ones
                // retired before the last few are named by none.)
                let excess = retired.len().saturating_sub(8);
                retired.drain(..excess);
            }
        }
        let Some(sheet) = sheet.as_mut() else { return };
        let holds = (picture.revision, picture.width, picture.height);
        if sheet.holds != holds {
            let colours = victory_settings::menu::PALETTE.map(|rgb| pixel_as(rgb, format, shown_as));
            // SAFETY: the buffer's mapping holds `needed` bytes: `height`
            // rows of `row` bytes, of which each takes `width` pixels.
            let rows = unsafe { std::slice::from_raw_parts_mut(sheet.data, needed) };
            for (to, from) in rows.chunks_exact_mut(row).zip(picture.pixels.chunks_exact(picture.width)) {
                for (to, index) in to.chunks_exact_mut(bytes_a_pixel).zip(from) {
                    to.copy_from_slice(&colours[usize::from(*index) % colours.len()][..bytes_a_pixel]);
                }
            }
            sheet.holds = holds;
        }
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(back) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&sheet.buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: format,
                        Width: picture.width as u32,
                        Height: picture.height as u32,
                        Depth: 1,
                        RowPitch: row as u32,
                    },
                },
            },
        };
        // In the middle; the picture is at most nine tenths of the frame.
        let (x, y) = ((width - picture.width as u32) / 2, (height - picture.height as u32) / 2);
        // SAFETY: an open list; the back buffer is a copy destination and
        // the buffer lives as long as the process.
        unsafe { list.CopyTextureRegion(&to, x, y, 0, &from, None) };
    }
}

/// A buffer of the performance overlay's picture.
struct GraphSheet {
    buffer: ID3D12Resource,
    data: *mut u8,
    /// The picture in it: revision, width, height (revision 0: none).
    holds: (u64, usize, usize),
    /// The last present that copies from it ([`crate::host::finished`]
    /// says when it has run; 0: one waited for).
    flown: u64,
}

// SAFETY: the pointer is the buffer's own mapping, used under the lock.
unsafe impl Send for GraphSheet {}

/// The overlay's buffers, for the frame they were made for: a new picture
/// goes into one no present in the air still copies from (presents are sent
/// ahead, [`crate::host::late_free_present`]), and the one shown last is
/// copied again until then. The old buffers of a resize stay a while.
struct Graph {
    frame: (u32, u32, DXGI_FORMAT, DXGI_FORMAT),
    bytes: usize,
    sheets: Vec<GraphSheet>,
    shown: Option<usize>,
    retired: Vec<ID3D12Resource>,
}

static GRAPH: Mutex<Option<Graph>> = Mutex::new(None);

/// Buffers the overlay's pictures take turns in.
const RING: usize = 4;

impl Host {
    /// Copies the performance overlay (`victory_settings::graph`) onto the
    /// top left of `back`, as [`Host::draw_menu`] copies the menu; the
    /// buffer copied from, for [`graph_flown`].
    pub(crate) fn draw_graph(
        &self,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        (width, height, format): (u32, u32, DXGI_FORMAT),
        shown_as: DXGI_FORMAT,
    ) -> Option<usize> {
        let picture = victory_settings::graph::picture()?;
        // (Copied at 8, 8: it must fit there. After a resize the next
        // picture, a quarter of a second later, is of the new scale.)
        if picture.width + 8 > width as usize || picture.height + 8 > height as usize {
            return None;
        }
        let bytes_a_pixel = pixel_bytes(format)?;
        let row = pitch(picture.width, bytes_a_pixel);
        let needed = row * picture.height;
        let mut guard = GRAPH.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_none_or(|g| g.frame != (width, height, format, shown_as) || g.bytes < needed) {
            let mut retired = Vec::new();
            if let Some(old) = guard.take() {
                retired = old.retired;
                retired.extend(old.sheets.into_iter().map(|s| s.buffer));
            }
            // (A resize settles every list in the air first: the ones
            // retired before the last few are named by none.)
            let excess = retired.len().saturating_sub(2 * RING);
            retired.drain(..excess);
            let mut sheets = Vec::with_capacity(RING);
            for _ in 0..RING {
                let (buffer, data) = self.upload_buffer(needed as u64)?;
                sheets.push(GraphSheet { buffer, data, holds: (0, 0, 0), flown: 0 });
            }
            *guard = Some(Graph { frame: (width, height, format, shown_as), bytes: needed, sheets, shown: None, retired });
        }
        let graph = guard.as_mut()?;
        let holds = (picture.revision, picture.width, picture.height);
        if graph.shown.is_none_or(|i| graph.sheets[i].holds != holds) {
            let finished = crate::host::finished();
            let free = (0..RING).find(|&i| Some(i) != graph.shown && graph.sheets[i].flown <= finished);
            if let Some(i) = free {
                let sheet = &mut graph.sheets[i];
                let colours = victory_settings::graph::PALETTE.map(|rgb| pixel_as(rgb, format, shown_as));
                // SAFETY: the buffer's mapping holds `needed` bytes or more:
                // `height` rows of `row` bytes, each taking `width` pixels;
                // no list in the air reads it.
                let rows = unsafe { std::slice::from_raw_parts_mut(sheet.data, needed) };
                for (to, from) in rows.chunks_exact_mut(row).zip(picture.pixels.chunks_exact(picture.width)) {
                    for (to, index) in to.chunks_exact_mut(bytes_a_pixel).zip(from) {
                        to.copy_from_slice(&colours[usize::from(*index) % colours.len()][..bytes_a_pixel]);
                    }
                }
                sheet.holds = holds;
                graph.shown = Some(i);
            }
            // Else every other buffer is still read: the picture before
            // stays a frame longer.
        }
        let i = graph.shown?;
        let sheet = &graph.sheets[i];
        let (_, w, h) = sheet.holds;
        if w + 8 > width as usize || h + 8 > height as usize {
            return None;
        }
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(back) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&sheet.buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: format,
                        Width: w as u32,
                        Height: h as u32,
                        Depth: 1,
                        RowPitch: pitch(w, bytes_a_pixel) as u32,
                    },
                },
            },
        };
        // SAFETY: an open list; the back buffer is a copy destination and
        // the buffer lives until no list in the air names it.
        unsafe { list.CopyTextureRegion(&to, 8, 8, 0, &from, None) };
        Some(i)
    }
}

/// The present that copied the overlay from buffer `sheet` went to the
/// card as flight `flown` (0: it was waited for).
pub(crate) fn graph_flown(sheet: usize, flown: u64) {
    if let Some(sheet) = GRAPH.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|g| g.sheets.get_mut(sheet)) {
        sheet.flown = sheet.flown.max(flown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_written_as_each_format_takes_them() {
        let c = [255, 128, 0];
        assert_eq!(pixel(c, DXGI_FORMAT_R8G8B8A8_UNORM)[..4], [255, 128, 0, 255]);
        assert_eq!(pixel(c, DXGI_FORMAT_B8G8R8A8_UNORM)[..4], [0, 128, 255, 255]);
        let ten = u32::from_le_bytes(pixel(c, DXGI_FORMAT_R10G10B10A2_UNORM)[..4].try_into().unwrap());
        assert_eq!((ten & 1023, ten >> 10 & 1023, ten >> 20 & 1023, ten >> 30), (1023, 513, 0, 3));
        let float = pixel(c, DXGI_FORMAT_R16G16B16A16_FLOAT);
        let at = |i: usize| u16::from_le_bytes([float[i * 2], float[i * 2 + 1]]);
        // 1.0 is 0x3C00; sRGB 128 is 0.2158 linear: 0x32E8 to the last bits
        assert_eq!((at(0), at(2), at(3)), (0x3C00, 0, 0x3C00));
        assert!((0x32E0..=0x32F0).contains(&at(1)), "{:#x}", at(1));
    }

    #[test]
    fn halves_of_the_numbers_a_colour_takes() {
        assert_eq!(half(0.0), 0);
        assert_eq!(half(1.0), 0x3C00);
        assert_eq!(half(0.5), 0x3800);
        assert_eq!(half(0.25), 0x3400);
        assert_eq!(half(7.0), 0x3C00, "held to 1");
    }

    #[test]
    fn rows_start_where_the_api_wants_them() {
        assert_eq!(pitch(100, 4), 512);
        assert_eq!(pitch(64, 4), 256);
        assert_eq!(pitch(2148, 8), 17408);
    }
}
