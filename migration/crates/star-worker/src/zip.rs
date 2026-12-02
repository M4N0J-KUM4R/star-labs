//! A minimal ZIP writer and reader — the archive format of the export.
//!
//! Canvas stores a course export as a ZIP: `CC::CCExporter` zips the export
//! directory (`canvas-src/lib/cc/cc_exporter.rb:58-103`, `copy_all_to_zip`)
//! and the cartridge manifest inside it is `imsmanifest.xml`
//! (`canvas-src/lib/cc/cc_helper.rb:90`).
//!
//! The workspace has no zip crate and no zip writer, so the port writes the
//! archive itself: the ZIP format with the **stored** (uncompressed) method,
//! which is the format every unzip implementation reads.
//!
//! The reader is part of the module on purpose: the tests prove the archive's
//! *content* with it, byte for byte, instead of asserting that "a file exists".
//!
//! Reference for the layout: PKWARE APPNOTE.TXT, section 4.3 (local file
//! header), 4.3.12 (central directory), 4.3.16 (end of central directory).

/// One file inside the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The path of the file inside the archive, with `/` separators.
    pub name: String,
    /// The bytes of the file.
    pub bytes: Vec<u8>,
}

/// The archive being built.
#[derive(Debug, Clone, Default)]
pub struct ZipBuilder {
    entries: Vec<Entry>,
}

impl ZipBuilder {
    /// A new, empty archive.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a file to the archive.
    pub fn add(&mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) {
        self.entries.push(Entry {
            name: name.into(),
            bytes: bytes.into(),
        });
    }

    /// The files in the archive, in the order they were added.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The bytes of the archive.
    pub fn build(&self, modified: i64) -> Vec<u8> {
        let (time, date) = dos_time(modified);
        let mut out: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();

        for entry in &self.entries {
            let name = entry.name.as_bytes();
            let crc = crc32(&entry.bytes);
            let size = entry.bytes.len() as u32;
            let offset = out.len() as u32;

            // Local file header.
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
            out.extend_from_slice(&0u16.to_le_bytes()); // stored
            out.extend_from_slice(&time.to_le_bytes());
            out.extend_from_slice(&date.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // no extra field
            out.extend_from_slice(name);
            out.extend_from_slice(&entry.bytes);

            // Central directory file header.
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0x0800u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // stored
            central.extend_from_slice(&time.to_le_bytes());
            central.extend_from_slice(&date.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra field
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk number
            central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name);
        }

        let central_offset = out.len() as u32;
        let central_size = central.len() as u32;
        let count = self.entries.len() as u16;
        out.extend_from_slice(&central);

        // End of central directory.
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // this disk
        out.extend_from_slice(&0u16.to_le_bytes()); // disk with the directory
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&central_size.to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // no comment

        out
    }
}

/// Read an archive back.
///
/// This is the reader the export tests use to prove what the archive
/// *contains*. It walks the central directory, so a broken archive fails
/// loudly instead of silently yielding fewer files.
pub fn read_archive(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let eocd = find_eocd(bytes).ok_or("the archive has no end-of-central-directory")?;
    let count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let mut offset = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;

    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if bytes.len() < offset + 46 {
            return Err("the central directory is truncated".to_string());
        }
        if bytes[offset..offset + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err("the central directory entry has a wrong signature".to_string());
        }
        let crc = u32::from_le_bytes([
            bytes[offset + 16],
            bytes[offset + 17],
            bytes[offset + 18],
            bytes[offset + 19],
        ]);
        let size = u32::from_le_bytes([
            bytes[offset + 24],
            bytes[offset + 25],
            bytes[offset + 26],
            bytes[offset + 27],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[offset + 28], bytes[offset + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[offset + 30], bytes[offset + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[offset + 32], bytes[offset + 33]]) as usize;
        let local = u32::from_le_bytes([
            bytes[offset + 42],
            bytes[offset + 43],
            bytes[offset + 44],
            bytes[offset + 45],
        ]) as usize;
        let name = String::from_utf8(bytes[offset + 46..offset + 46 + name_len].to_vec())
            .map_err(|_| "the archive holds a name that is not UTF-8".to_string())?;
        offset += 46 + name_len + extra_len + comment_len;

        if bytes.len() < local + 30 {
            return Err("the local file header is truncated".to_string());
        }
        if bytes[local..local + 4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err("the local file header has a wrong signature".to_string());
        }
        let local_name_len = u16::from_le_bytes([bytes[local + 26], bytes[local + 27]]) as usize;
        let local_extra_len = u16::from_le_bytes([bytes[local + 28], bytes[local + 29]]) as usize;
        let start = local + 30 + local_name_len + local_extra_len;
        if bytes.len() < start + size {
            return Err("the archive holds a truncated file".to_string());
        }
        let data = bytes[start..start + size].to_vec();
        if crc32(&data) != crc {
            return Err(format!("the archive holds a corrupt file: {name}"));
        }
        entries.push(Entry { name, bytes: data });
    }

    Ok(entries)
}

/// The bytes of one file of the archive.
pub fn entry_bytes<'a>(entries: &'a [Entry], name: &str) -> Option<&'a [u8]> {
    entries
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.bytes.as_slice())
}

/// The index of the end-of-central-directory record.
fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let start = bytes.len().saturating_sub(22 + 0xffff);
    (start..=bytes.len() - 22)
        .rev()
        .find(|index| bytes[*index..*index + 4] == [0x50, 0x4b, 0x05, 0x06])
}

/// The DOS time and date of a Unix timestamp.
///
/// DOS time counts from 1980 and is stored in two 16-bit words; the port
/// writes the export's own timestamp, so the archive is reproducible.
fn dos_time(unix_seconds: i64) -> (u16, u16) {
    let days = unix_seconds.div_euclid(86_400);
    let seconds_of_day = unix_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;

    let year = year.clamp(1980, 2107);
    let date = (((year - 1980) as u16) << 9) | ((month as u16) << 5) | day as u16;
    let time = ((hour as u16) << 11) | ((minute as u16) << 5) | (second as u16 / 2);
    (time, date)
}

/// The calendar date of a count of days since 1970-01-01 (Howard Hinnant's
/// algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// The CRC-32 of the bytes (IEEE 802.3, the polynomial ZIP uses).
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320u32 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_reads_back_what_was_written() {
        let mut builder = ZipBuilder::new();
        builder.add("imsmanifest.xml", b"<manifest/>".to_vec());
        builder.add("wiki_content/page-1.html", b"<h1>Hello</h1>".to_vec());

        let bytes = builder.build(1_700_000_000);
        let entries = read_archive(&bytes).expect("the archive reads back");

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "imsmanifest.xml");
        assert_eq!(
            entry_bytes(&entries, "imsmanifest.xml"),
            Some(&b"<manifest/>"[..])
        );
        assert_eq!(
            entry_bytes(&entries, "wiki_content/page-1.html"),
            Some(&b"<h1>Hello</h1>"[..])
        );
    }

    #[test]
    fn an_empty_archive_is_still_an_archive() {
        let bytes = ZipBuilder::new().build(1_700_000_000);
        assert_eq!(&bytes[0..4], &[0x50, 0x4b, 0x05, 0x06]);
        assert!(read_archive(&bytes).expect("reads back").is_empty());
    }

    #[test]
    fn a_corrupt_file_is_reported() {
        let mut builder = ZipBuilder::new();
        builder.add("a.txt", b"hello".to_vec());
        let mut bytes = builder.build(1_700_000_000);
        // Break the stored bytes of the first file.
        let position = bytes
            .windows(5)
            .position(|window| window == b"hello")
            .expect("the bytes are there");
        bytes[position] = b'H';
        assert!(read_archive(&bytes).is_err());
    }

    #[test]
    fn the_crc_matches_the_known_values() {
        // The CRC-32 of "123456789" is 0xcbf43926.
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn the_dos_date_is_the_calendar_date() {
        // 2023-11-14T22:13:20Z is 1700000000.
        let (time, date) = dos_time(1_700_000_000);
        let year = ((date >> 9) & 0x7f) + 1980;
        let month = (date >> 5) & 0x0f;
        let day = date & 0x1f;
        assert_eq!((year, month, day), (2023, 11, 14));
        assert_eq!(time >> 11, 22);
    }
}
