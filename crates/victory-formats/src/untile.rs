//! The index maths of a GPU untile: what a compute shader needs to copy a
//! tiled texture's mip into linear rows with one load and one store per
//! element, for every mode [`Layout::offset`] addresses (linear and the
//! modes without pipe or bank XOR, thin and thick, with mip tails).
//!
//! The address of element `(x, y, z)` of a mip is a sum of three parts, each
//! of one coordinate: [`Layout::offset`] adds a row part and a column part
//! (`row`, `column`), and the bits a depth slice or array slice sets in a
//! block are their own (the swizzle patterns give each coordinate bit its
//! own address bit, and without XOR none of them mix). So three tables, one
//! per axis, give every address: `columns[x] + rows[y] + depths[z]`. The
//! column table carries the mip's offset (and its place in the tail), the
//! depth table an array slice's (or a thick slab's) offset.
//!
//! [`emulate`] does what the shader does, element by element, for the tests
//! that hold the tables to [`Layout::detile`] bit for bit.

use crate::texture::{Dimension, Error, Layout};

/// The three tables of one mip, in bytes from the texture's first byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tables {
    /// Of each element of a row (mip offset included).
    pub columns: Vec<u32>,
    /// Of each row, less the first row's.
    pub rows: Vec<u32>,
    /// Of each depth slice (3D) or array slice, less the first's.
    pub depths: Vec<u32>,
}

impl Tables {
    /// The words of the three tables, columns first.
    pub fn words(&self) -> usize {
        self.columns.len() + self.rows.len() + self.depths.len()
    }
}

/// The tables of mip `mip` of `layout`. [`Error::Unsupported`] for a mode
/// [`Layout::offset`] does not address (XOR modes, MSAA), and for a texture
/// whose addresses do not fit 32 bits (the shader's).
pub fn tables(layout: &Layout, mip: u32) -> Result<Tables, Error> {
    if !layout.addressable() {
        return Err(Error::Unsupported);
    }
    if layout.size > u64::from(u32::MAX) {
        return Err(Error::Unsupported);
    }
    let m = layout.mips.get(mip as usize).ok_or(Error::Invalid)?;
    let depth = if layout.desc.dimension == Dimension::Tex3d { m.depth } else { layout.desc.depth };
    let at = |x: u32, y: u32, z: u32| layout.offset(mip, x, y, z);
    let origin = at(0, 0, 0)?;
    let word = |v: u64| u32::try_from(v).map_err(|_| Error::Unsupported);
    let columns = (0..m.width).map(|x| word(at(x, 0, 0)?)).collect::<Result<Vec<_>, _>>()?;
    let rows = (0..m.height).map(|y| word(at(0, y, 0)? - origin)).collect::<Result<Vec<_>, _>>()?;
    let depths = (0..depth).map(|z| word(at(0, 0, z)? - origin)).collect::<Result<Vec<_>, _>>()?;
    Ok(Tables { columns, rows, depths })
}

/// Elements one shader thread stores: four bytes' worth for elements under
/// four bytes (a thread stores one 32-bit word), one otherwise.
pub fn lanes(element_bytes: u32) -> u32 {
    (4 / element_bytes).max(1)
}

/// What the untile shader does for one subresource (mip `mip`, array slice
/// `slice`, or every depth slice of a 3D mip with `slice` 0), in the
/// shader's order and with its loads: `tiled` is the texture's memory as
/// the shader reads it (32-bit words), `linear` the rows it writes, rows
/// `row_pitch` bytes apart and depth slices `depth_pitch` (a multiple of 4,
/// as the copy footprints are). Elements under four bytes are stored a
/// word at a time: the bytes of the last word of a row past the row's end
/// are zeros (row padding, which a copy does not read).
pub fn emulate(
    layout: &Layout,
    mip: u32,
    slice: u32,
    tiled: &[u8],
    linear: &mut [u8],
    row_pitch: usize,
    depth_pitch: usize,
) -> Result<(), Error> {
    let t = tables(layout, mip)?;
    let m = &layout.mips[mip as usize];
    let eb = layout.desc.element_bytes;
    let (z_first, depth) = if layout.desc.dimension == Dimension::Tex3d { (0, m.depth) } else { (slice, 1) };
    let load = |at: u32| -> Result<u32, Error> {
        let at = at as usize & !3;
        let w = tiled.get(at..at + 4).ok_or(Error::TooSmall)?;
        Ok(u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
    };
    let mut store = |to: usize, w: u32| -> Result<(), Error> {
        linear.get_mut(to..to + 4).ok_or(Error::TooSmall)?.copy_from_slice(&w.to_le_bytes());
        Ok(())
    };
    let k = lanes(eb);
    let threads_x = m.width.div_ceil(k);
    for z in 0..depth {
        let zpart = *t.depths.get((z_first + z) as usize).ok_or(Error::Invalid)?;
        for y in 0..m.height {
            let rowz = t.rows[y as usize].wrapping_add(zpart);
            let to = z as usize * depth_pitch + y as usize * row_pitch;
            for tx in 0..threads_x {
                if eb >= 4 {
                    let x = tx;
                    let at = rowz.wrapping_add(t.columns[x as usize]);
                    let to = to + (x * eb) as usize;
                    for word in 0..eb / 4 {
                        store(to + 4 * word as usize, load(at + 4 * word)?)?;
                    }
                } else {
                    let x0 = tx * k;
                    let mut w = 0u32;
                    for i in 0..k {
                        let x = x0 + i;
                        if x < m.width {
                            let at = rowz.wrapping_add(t.columns[x as usize]);
                            let mask = if eb == 1 { 0xff } else { 0xffff };
                            let v = (load(at)? >> ((at & 3) * 8)) & mask;
                            w |= v << (i * eb * 8);
                        }
                    }
                    store(to + (x0 * eb) as usize, w)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture::{Desc, Swizzle};

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn desc(dimension: Dimension, (width, height, depth): (u32, u32, u32), mips: u32, element_bytes: u32, block: u32, swizzle: Swizzle) -> Desc {
        Desc { dimension, width, height, depth, mips, element_bytes, block, samples: 1, swizzle }
    }

    /// Every subresource of `d`, untiled as the shader does it and by
    /// `Layout::detile`, from the same random bytes: the bytes of every row
    /// the same (the shader's padding past a row's end is not compared).
    fn exact(d: &Desc, seed: &mut u64) -> Result<usize, String> {
        let layout = Layout::new(d).map_err(|e| format!("{d:?}: {e:?}"))?;
        let mut tiled = vec![0u8; layout.size as usize + 16];
        for chunk in tiled.chunks_mut(8) {
            let r = xorshift(seed).to_le_bytes();
            chunk.copy_from_slice(&r[..chunk.len()]);
        }
        let eb = d.element_bytes as usize;
        let slices = if d.dimension == Dimension::Tex3d { 1 } else { d.depth };
        let mut checked = 0;
        for slice in 0..slices {
            for mip in 0..d.mips {
                let m = &layout.mips[mip as usize];
                // Footprint-like pitches: rows on 256 bytes, as the host's.
                let row_pitch = (m.width as usize * eb).next_multiple_of(256);
                let depth_pitch = row_pitch * m.height as usize;
                let len = depth_pitch * m.depth.max(1) as usize + 4;
                let mut want = vec![0u8; len];
                let mut got = vec![0u8; len];
                layout.detile(&tiled, mip, slice, &mut want, row_pitch, depth_pitch).map_err(|e| format!("detile {e:?}"))?;
                emulate(&layout, mip, slice, &tiled, &mut got, row_pitch, depth_pitch).map_err(|e| format!("emulate {e:?}"))?;
                for z in 0..m.depth as usize {
                    for y in 0..m.height as usize {
                        let at = z * depth_pitch + y * row_pitch;
                        let row = at..at + m.width as usize * eb;
                        if got[row.clone()] != want[row.clone()] {
                            let x = (row.clone()).find(|&i| got[i] != want[i]).map_or(0, |i| (i - at) / eb);
                            return Err(format!("{d:?}: mip {mip} slice {slice} z {z} row {y}: element {x} differs"));
                        }
                    }
                }
                checked += 1;
            }
        }
        Ok(checked)
    }

    const TEX2D: Dimension = Dimension::Tex2d;
    const TEX3D: Dimension = Dimension::Tex3d;

    #[test]
    fn the_shader_maths_matches_detile_for_32_64_and_128_bpp() {
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_256B_S, Swizzle::SW_256B_D, Swizzle::SW_4KB_S, Swizzle::SW_4KB_D, Swizzle::SW_64KB_S, Swizzle::SW_64KB_D] {
            for eb in [4, 8, 16] {
                for (size, mips) in [((1000, 600, 1), 1), ((256, 256, 1), 9), ((333, 77, 1), 9), ((1, 1, 1), 1), ((4096, 64, 1), 13)] {
                    exact(&desc(TEX2D, size, mips, eb, 1, swizzle), &mut seed).unwrap();
                }
            }
        }
    }

    #[test]
    fn the_shader_maths_matches_detile_for_8_and_16_bpp() {
        let mut seed = 7;
        for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S, Swizzle::SW_64KB_S, Swizzle::SW_64KB_D] {
            for eb in [1, 2] {
                for (size, mips) in [((1001, 601, 1), 1), ((255, 129, 1), 8), ((3, 5, 1), 3)] {
                    exact(&desc(TEX2D, size, mips, eb, 1, swizzle), &mut seed).unwrap();
                }
            }
        }
    }

    /// BC1 (8-byte blocks), BC3, BC5 and BC7 (16-byte blocks), with odd
    /// sizes and full chains down to their tails.
    #[test]
    fn the_shader_maths_matches_detile_for_block_compression() {
        let mut seed = 11;
        for swizzle in [Swizzle::SW_4KB_S, Swizzle::SW_64KB_S, Swizzle::SW_64KB_D, Swizzle::LINEAR] {
            for eb in [8, 16] {
                for (size, mips) in [((500, 300, 1), 1), ((1024, 1024, 1), 11), ((1366, 768, 1), 11), ((4, 4, 1), 1), ((2048, 512, 1), 12)] {
                    exact(&desc(TEX2D, size, mips, eb, 4, swizzle), &mut seed).unwrap();
                }
            }
        }
    }

    #[test]
    fn the_shader_maths_matches_detile_for_2d_arrays() {
        let mut seed = 13;
        for swizzle in [Swizzle::SW_64KB_D, Swizzle::SW_64KB_S, Swizzle::SW_4KB_S, Swizzle::LINEAR] {
            exact(&desc(TEX2D, (256, 256, 6), 9, 4, 1, swizzle), &mut seed).unwrap();
            exact(&desc(TEX2D, (300, 200, 5), 9, 16, 4, swizzle), &mut seed).unwrap();
            exact(&desc(TEX2D, (64, 64, 3), 7, 8, 4, swizzle), &mut seed).unwrap();
            exact(&desc(TEX2D, (17, 9, 4), 5, 2, 1, swizzle), &mut seed).unwrap();
        }
    }

    /// Thick 3D blocks (`S` modes on a 3D texture), deep and shallow, with
    /// chains; and linear 3D.
    #[test]
    fn the_shader_maths_matches_detile_for_thick_3d() {
        let mut seed = 17;
        for swizzle in [Swizzle::SW_64KB_S, Swizzle::SW_4KB_S, Swizzle::LINEAR] {
            for eb in [1, 2, 4, 8, 16] {
                for (size, mips) in [((64, 64, 64), 7), ((33, 17, 9), 6), ((128, 32, 3), 8), ((8, 8, 40), 1)] {
                    let n = exact(&desc(TEX3D, size, mips, eb, 1, swizzle), &mut seed).unwrap();
                    assert_eq!(n, mips as usize);
                }
            }
        }
    }

    /// The modes the tables cannot serve are refused, not guessed.
    #[test]
    fn xor_modes_and_msaa_are_refused() {
        let d = desc(TEX2D, (256, 256, 1), 1, 4, 1, Swizzle::SW_64KB_D_X);
        assert_eq!(tables(&Layout::new(&d).unwrap(), 0), Err(Error::Unsupported));
        let d = Desc { samples: 4, ..desc(TEX2D, (256, 256, 1), 1, 4, 1, Swizzle::SW_64KB_D) };
        assert_eq!(tables(&Layout::new(&d).unwrap(), 0), Err(Error::Unsupported));
    }
}
