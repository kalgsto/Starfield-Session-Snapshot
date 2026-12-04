use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PeVersionInfo {
    pub file_version: String,
    pub product_version: String,
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let slice = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let slice = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[derive(Debug, Clone, Copy)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_size: u32,
    raw_offset: u32,
}

fn rva_to_offset(rva: u32, sections: &[Section]) -> Option<usize> {
    for s in sections {
        let span = s.virtual_size.max(s.raw_size);
        if rva >= s.virtual_address && rva < s.virtual_address.saturating_add(span) {
            let delta = rva - s.virtual_address;
            if delta < s.raw_size {
                return Some((s.raw_offset + delta) as usize);
            }
        }
    }
    None
}

fn find_rt_version_data(buf: &[u8], rsrc_base: usize, sections: &[Section]) -> Option<(usize, usize)> {
    // Level 1: Type directory -> look for ID 16 (RT_VERSION)
    let l1_named = read_u16_le(buf, rsrc_base + 12)? as usize;
    let l1_id = read_u16_le(buf, rsrc_base + 14)? as usize;
    let mut l2_off = None;
    for i in 0..l1_id {
        let e = rsrc_base + 16 + (l1_named + i) * 8;
        let id = read_u32_le(buf, e)?;
        let off = read_u32_le(buf, e + 4)?;
        if id == 16 && (off & 0x8000_0000) != 0 {
            l2_off = Some(rsrc_base + (off & 0x7FFF_FFFF) as usize);
            break;
        }
    }
    let l2 = l2_off?;

    // Level 2: Name/ID directory -> pick first entry
    let l2_named = read_u16_le(buf, l2 + 12)? as usize;
    let l2_id = read_u16_le(buf, l2 + 14)? as usize;
    if l2_named + l2_id == 0 {
        return None;
    }
    let l2_first_off = read_u32_le(buf, l2 + 16 + 4)?;
    if (l2_first_off & 0x8000_0000) == 0 {
        return None;
    }
    let l3 = rsrc_base + (l2_first_off & 0x7FFF_FFFF) as usize;

    // Level 3: Language directory -> pick first entry (points to IMAGE_RESOURCE_DATA_ENTRY)
    let l3_named = read_u16_le(buf, l3 + 12)? as usize;
    let l3_id = read_u16_le(buf, l3 + 14)? as usize;
    if l3_named + l3_id == 0 {
        return None;
    }
    let data_entry_rel = read_u32_le(buf, l3 + 16 + 4)?;
    if (data_entry_rel & 0x8000_0000) != 0 {
        return None;
    }
    let data_entry = rsrc_base + data_entry_rel as usize;
    let data_rva = read_u32_le(buf, data_entry)?;
    let data_size = read_u32_le(buf, data_entry + 4)? as usize;
    let file_off = rva_to_offset(data_rva, sections)?;
    Some((file_off, data_size))
}

fn parse_fixed_file_info(slice: &[u8]) -> Option<PeVersionInfo> {
    // VS_FIXEDFILEINFO magic signature: 0xFEEF04BD (little-endian: BD 04 EF FE)
    let sig = [0xBDu8, 0x04, 0xEF, 0xFE];
    let pos = slice.windows(4).position(|w| w == sig)?;
    let file_ms = read_u32_le(slice, pos + 8)?;
    let file_ls = read_u32_le(slice, pos + 12)?;
    let prod_ms = read_u32_le(slice, pos + 16)?;
    let prod_ls = read_u32_le(slice, pos + 20)?;

    let fmt_ver = |ms: u32, ls: u32| -> String {
        format!(
            "{}.{}.{}.{}",
            (ms >> 16) & 0xFFFF,
            ms & 0xFFFF,
            (ls >> 16) & 0xFFFF,
            ls & 0xFFFF
        )
    };

    Some(PeVersionInfo {
        file_version: fmt_ver(file_ms, file_ls),
        product_version: fmt_ver(prod_ms, prod_ls),
    })
}

/// Pure-Rust cross-platform PE version reader (works on Windows, Linux, and macOS).
pub fn read_pe_version_from_bytes(buf: &[u8]) -> Option<PeVersionInfo> {
    if buf.len() < 0x40 || &buf[0..2] != b"MZ" {
        return None;
    }
    let pe_off = read_u32_le(buf, 0x3C)? as usize;
    if buf.get(pe_off..pe_off + 4)? != b"PE\0\0" {
        return None;
    }
    let coff = pe_off + 4;
    let num_sections = read_u16_le(buf, coff + 2)? as usize;
    let opt_size = read_u16_le(buf, coff + 16)? as usize;
    let opt_start = coff + 20;
    let magic = read_u16_le(buf, opt_start)?;

    // Resource table is DataDirectory[2]
    let data_dir_off = match magic {
        0x10B => opt_start + 96,  // PE32
        0x20B => opt_start + 112, // PE32+
        _ => return None,
    };
    let rsrc_rva = read_u32_le(buf, data_dir_off + 16)?;
    let rsrc_size = read_u32_le(buf, data_dir_off + 20)?;
    if rsrc_rva == 0 || rsrc_size == 0 {
        return None;
    }

    let sec_start = opt_start + opt_size;
    let mut sections = Vec::with_capacity(num_sections.min(96));
    for i in 0..num_sections.min(96) {
        let off = sec_start + i * 40;
        if off + 40 > buf.len() {
            break;
        }
        sections.push(Section {
            virtual_size: read_u32_le(buf, off + 8)?,
            virtual_address: read_u32_le(buf, off + 12)?,
            raw_size: read_u32_le(buf, off + 16)?,
            raw_offset: read_u32_le(buf, off + 20)?,
        });
    }

    let rsrc_base = rva_to_offset(rsrc_rva, &sections)?;
    let (ver_off, ver_size) = find_rt_version_data(buf, rsrc_base, &sections)?;
    let end = ver_off.checked_add(ver_size)?.min(buf.len());
    let ver_slice = buf.get(ver_off..end)?;
    parse_fixed_file_info(ver_slice)
}

pub fn read_pe_version(path: &Path) -> Option<PeVersionInfo> {
    let mut file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    // Guard against absurdly huge files; Starfield.exe is ~150MB, SFSE DLLs are <20MB.
    // For very large files we still read headers + .rsrc section cleanly without loading the whole file.
    if meta.len() <= 32 * 1024 * 1024 {
        let mut buf = Vec::with_capacity(meta.len() as usize);
        file.read_to_end(&mut buf).ok()?;
        return read_pe_version_from_bytes(&buf);
    }

    // Large binary fast-path (e.g., Starfield.exe): read first 4KB headers, then seek directly to .rsrc
    use std::io::{Seek, SeekFrom};
    let mut hdr = vec![0u8; 4096];
    let n = file.read(&mut hdr).ok()?;
    hdr.truncate(n);
    if hdr.len() < 0x40 || &hdr[0..2] != b"MZ" {
        return None;
    }
    let pe_off = read_u32_le(&hdr, 0x3C)? as usize;
    if hdr.get(pe_off..pe_off + 4)? != b"PE\0\0" {
        return None;
    }
    let coff = pe_off + 4;
    let num_sections = read_u16_le(&hdr, coff + 2)? as usize;
    let opt_size = read_u16_le(&hdr, coff + 16)? as usize;
    let opt_start = coff + 20;
    let magic = read_u16_le(&hdr, opt_start)?;
    let data_dir_off = match magic {
        0x10B => opt_start + 96,
        0x20B => opt_start + 112,
        _ => return None,
    };
    let rsrc_rva = read_u32_le(&hdr, data_dir_off + 16)?;
    if rsrc_rva == 0 {
        return None;
    }

    let sec_start = opt_start + opt_size;
    let mut rsrc_sec = None;
    for i in 0..num_sections.min(96) {
        let off = sec_start + i * 40;
        if off + 40 > hdr.len() {
            break;
        }
        let s = Section {
            virtual_size: read_u32_le(&hdr, off + 8)?,
            virtual_address: read_u32_le(&hdr, off + 12)?,
            raw_size: read_u32_le(&hdr, off + 16)?,
            raw_offset: read_u32_le(&hdr, off + 20)?,
        };
        let span = s.virtual_size.max(s.raw_size);
        if rsrc_rva >= s.virtual_address && rsrc_rva < s.virtual_address.saturating_add(span) {
            rsrc_sec = Some(s);
            break;
        }
    }
    let s = rsrc_sec?;
    let read_len = (s.raw_size as usize).min(4 * 1024 * 1024);
    let mut rsrc_buf = vec![0u8; read_len];
    file.seek(SeekFrom::Start(s.raw_offset as u64)).ok()?;
    file.read_exact(&mut rsrc_buf).ok()?;
    // Search directly for VS_FIXEDFILEINFO signature inside .rsrc
    parse_fixed_file_info(&rsrc_buf)
}
