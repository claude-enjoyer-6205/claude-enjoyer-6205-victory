//! Whether the card can read a range of title memory where it is, and how:
//! the buffer to read through, and where each 64 KiB page of the range
//! lies in it. For readers that take a page list (the GPU untile of title
//! textures, `crate::texture::untile`), so that a texture whose pages the
//! title mapped out of order is read in place too, not only one run.
//!
//! The answer comes from the GPU arena (`VICTORY_GPU_ARENA`, Stage 2 of
//! `docs/in-place-plan.md`, [`super::arena::lookup`]) when the range lies
//! in it: one run in a window's import, which the arena keeps only as a
//! clean dma-buf. Elsewhere from the page pool's windows (`VICTORY_UMA`,
//! [`super::uma::window_for`]): every page of the range must be a view of
//! one section, and all of them must lie in one window. Other private
//! memory has no answer. With the page list (`VICTORY_PAGE_LIST`,
//! [`super::pages::reach`]) the table answers first: any pages in one
//! import, also pages of several sections in one group.

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use super::{K64, uma};

/// Title memory the card reads in place.
#[derive(Clone)]
pub(crate) struct Reach {
    /// What the card reads through (kept alive by whoever records a read).
    pub(crate) buffer: ID3D12Resource,
    /// Its GPU address: the base the page offsets count from.
    pub(crate) gpu: u64,
    /// For each 64 KiB page of the range, from the one holding its first
    /// byte: the page's first byte, in bytes from `gpu`.
    pub(crate) pages: Vec<u32>,
    /// The range's first byte in its first page.
    pub(crate) first: u32,
    /// Whether the pages are one run (their offsets follow each other).
    pub(crate) run: bool,
}

/// Why a range is not in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Away {
    /// Unified memory is off, or the card does not see our views.
    Off,
    /// A part of it is no view of the page pool (private memory, or not
    /// mapped at all), or it is arena memory no window has imported yet.
    NotPool,
    /// Its pages are views of more than one section, or of pages too far
    /// apart for one window.
    Spread,
    /// A view that does not start and end on a 64 KiB page.
    Unaligned,
    /// The window was refused or could not be made.
    Refused,
}

/// Where `[at, at + len)` is for the card, if it can read all of it in
/// place now. What the title maps later is not followed: ask again.
pub(crate) fn card_range(at: usize, len: usize) -> Result<Reach, Away> {
    if uma::level() == 0 || len == 0 {
        return Err(Away::Off);
    }
    if super::arena::holds(at as u64, len as u64) {
        return arena_range(at, len);
    }
    // The page list (`VICTORY_PAGE_LIST`): one atomic load a page, and pages of
    // several sections in one group's import are one buffer. Pages of one
    // section in two windows' entries are not; the views below find the
    // window that holds both.
    // Any miss asks the views as before (counted in the page list's line).
    if super::pages::on()
        && let Ok(reach) = super::pages::reach(at, len)
    {
        return Ok(reach);
    }
    let start = at & !(K64 - 1);
    let end = at.saturating_add(len).next_multiple_of(K64);
    let mut pages: Vec<(usize, u64)> = Vec::with_capacity((end - start) / K64);
    {
        let v = super::views();
        let first = v.views.range(..=start).next_back().filter(|(base, view)| *base + view.0 > start).map(|(base, _)| *base);
        let mut reached = start;
        for (&base, &(bytes, section, offset)) in first.iter().filter_map(|b| v.views.get_key_value(b)).chain(v.views.range(start + 1..end)) {
            if base % K64 != 0 || bytes % K64 != 0 || offset % K64 as u64 != 0 {
                return Err(Away::Unaligned);
            }
            if base > reached {
                return Err(Away::NotPool);
            }
            let from = reached.max(base);
            let to = (base + bytes).min(end);
            for page in (from..to).step_by(K64) {
                pages.push((section, offset + (page - base) as u64));
            }
            reached = to;
        }
        if reached < end {
            return Err(Away::NotPool);
        }
    }
    let section = pages[0].0;
    if pages.iter().any(|p| p.0 != section) {
        return Err(Away::Spread);
    }
    let low = pages.iter().map(|p| p.1).min().unwrap_or(0);
    let high = pages.iter().map(|p| p.1).max().unwrap_or(0) + K64 as u64;
    let placed = uma::window_for(section, low, high - low).ok_or(if uma::coherent() { Away::Spread } else { Away::Off })?;
    // The window's first byte: the placement is for title memory at `low`.
    let base = low - placed.bias;
    let run = pages.windows(2).all(|w| w[1].1 == w[0].1 + K64 as u64);
    let pages = pages.iter().map(|p| u32::try_from(p.1 - base)).collect::<Result<Vec<_>, _>>().map_err(|_| Away::Refused)?;
    Ok(Reach { buffer: placed.buffer, gpu: placed.gpu - placed.bias, pages, first: (at - start) as u32, run })
}

/// [`card_range`] in the GPU arena: one run in the import that holds it.
fn arena_range(at: usize, len: usize) -> Result<Reach, Away> {
    let placed = super::arena::lookup(at as u64, len as u64).ok_or(Away::NotPool)?;
    let (pages, first) = arena_pages(placed.bias, at, len)?;
    Ok(Reach { buffer: placed.buffer, gpu: placed.gpu - placed.bias, pages, first, run: true })
}

/// The pages of `[at, at + len)` for [`Reach`], which lies `bias` bytes
/// into its buffer: the offset of each 64 KiB page from the one holding
/// `at`, and `at`'s byte in it.
fn arena_pages(bias: u64, at: usize, len: usize) -> Result<(Vec<u32>, u32), Away> {
    let first = at % K64;
    let page = bias.checked_sub(first as u64).filter(|p| p % K64 as u64 == 0).ok_or(Away::Unaligned)?;
    let count = (first + len).div_ceil(K64);
    let pages = (0..count as u64)
        .map(|n| u32::try_from(page + n * K64 as u64))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Away::Refused)?;
    Ok((pages, first as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_pages_follow_each_other_from_the_first() {
        let k = K64 as u64;
        // Page-aligned, one page.
        assert_eq!(arena_pages(3 * k, 0x10000, 1), Ok((vec![3 * k as u32], 0)));
        // Starting into a page, across three.
        assert_eq!(arena_pages(3 * k + 0x100, 0x20100, 2 * K64), Ok((vec![3 * k as u32, 4 * k as u32, 5 * k as u32], 0x100)));
        // Ending on a page's end: no page more.
        assert_eq!(arena_pages(0, 0, 2 * K64), Ok((vec![0, k as u32], 0)));
        // Buffer and title disagree on where pages begin.
        assert_eq!(arena_pages(3 * k + 0x200, 0x20100, 4), Err(Away::Unaligned));
        assert_eq!(arena_pages(0x50, 0x100, 4), Err(Away::Unaligned));
        // Past what a page offset holds.
        assert_eq!(arena_pages(u32::MAX as u64 + 1, 0, 4), Err(Away::Refused));
    }
}
