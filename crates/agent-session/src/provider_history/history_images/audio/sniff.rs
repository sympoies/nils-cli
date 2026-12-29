//! Inspect container headers and skip media payloads. Never load a whole
//! attachment to construct its history descriptor.
use std::fs::File;
use std::os::unix::fs::FileExt;

fn read<const N: usize>(file: &File, at: u64) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    file.read_exact_at(&mut bytes, at).ok()?;
    Some(bytes)
}

pub(super) fn audio(file: &File, len: u64) -> Option<&'static str> {
    let head = read::<12>(file, 0)?;
    match &head[..4] {
        b"OggS" => ogg(file, len),
        b"RIFF" => wave(file, len, &head),
        _ if &head[4..8] == b"ftyp" => mp4(file, len),
        _ => mp3(file, len, &head),
    }
}

fn ogg(file: &File, len: u64) -> Option<&'static str> {
    let mut at = 0;
    let mut serial = None;
    // Check every beginning-of-stream page, including multiplexed and
    // chained streams. Skip packet bodies using the lacing table.
    let mut lacing = [0; 255];
    let mut budget = 1024 * 1024usize;
    while at < len {
        let header = read::<27>(file, at)?;
        if &header[..5] != b"OggS\0" || header[5] & !7 != 0 {
            return None;
        }
        let n = header[26] as usize;
        budget = budget.checked_sub(27 + n)?;
        at += 27;
        file.read_exact_at(&mut lacing[..n], at).ok()?;
        at += n as u64;
        let size: u64 = lacing[..n].iter().map(|&v| u64::from(v)).sum();
        if at + size > len {
            return None;
        }
        let id = u32::from_le_bytes(header[14..18].try_into().ok()?);
        if header[5] & 2 != 0 {
            if header[5] & 1 != 0 || n == 0 || lacing[0] < 19 {
                return None;
            }
            let packet = read::<19>(file, at)?;
            let opus =
                &packet[..8] == b"OpusHead" && (1..16).contains(&packet[8]) && packet[9] != 0;
            let vorbis =
                &packet[..11] == b"\x01vorbis\0\0\0\0" && lacing[0] >= 30 && packet[11] != 0;
            if !opus && !vorbis {
                return None;
            }
            serial = Some(id);
        } else if serial != Some(id) {
            return None;
        }
        at += size;
    }
    serial.map(|_| "audio/ogg")
}

fn mp3(file: &File, len: u64, head: &[u8; 12]) -> Option<&'static str> {
    let mut at = 0;
    if &head[..3] == b"ID3" {
        if !(2..=4).contains(&head[3]) || head[6..10].iter().any(|b| *b >= 128) {
            return None;
        }
        let size = head[6..10]
            .iter()
            .fold(0u64, |n, &b| (n << 7) | u64::from(b));
        at = 10
            + size
            + if head[3] == 4 && head[5] & 0x10 != 0 {
                10
            } else {
                0
            };
    }
    let [sync, flags, rate, _] = read::<4>(file, at)?;
    let version = (flags >> 3) & 3;
    if sync != 0xff || flags & 0xe6 != 0xe2 || version == 1 {
        return None;
    }
    // MPEG Layer III has different bit rates and frame sizes for MPEG-1
    // and MPEG-2/2.5. A sync word or ID3 tag alone is insufficient.
    let rates: [u64; 14] = if version == 3 {
        [
            32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ]
    } else {
        [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
    };
    let kbps = rates.get(usize::from(rate >> 4).checked_sub(1)?)?;
    let hz = [44100, 48000, 32000].get(usize::from((rate >> 2) & 3))?
        / match version {
            3 => 1,
            2 => 2,
            _ => 4,
        };
    let frame = if version == 3 { 144000 } else { 72000 } * kbps / hz + u64::from((rate >> 1) & 1);
    (at + frame <= len).then_some("audio/mpeg")
}

fn wave(file: &File, len: u64, head: &[u8; 12]) -> Option<&'static str> {
    if &head[8..] != b"WAVE"
        || u64::from(u32::from_le_bytes(head[4..8].try_into().ok()?)) + 8 != len
    {
        return None;
    }
    let mut at = 12;
    let mut format = false;
    let mut data = false;
    for _ in 0..1024 {
        if at == len {
            return (format && data).then_some("audio/wav");
        }
        let header = read::<8>(file, at)?;
        let size = u64::from(u32::from_le_bytes(header[4..].try_into().ok()?));
        at += 8;
        if at + size > len {
            return None;
        }
        match &header[..4] {
            b"fmt " if size >= 16 => {
                let info = read::<8>(file, at)?;
                format = info[..2] != [0; 2] && info[2..4] != [0; 2] && info[4..] != [0; 4];
            }
            b"data" => data = size > 0,
            _ => {}
        }
        at += size + (size & 1);
    }
    None
}

struct Boxes<'a> {
    file: &'a File,
    remaining: usize,
}

impl Boxes<'_> {
    // Descend only the fixed moov/trak/mdia hierarchy. Each level must
    // carry its required child. Reject ambiguous or non-audio tracks.
    fn inspect(&mut self, mut at: u64, end: u64, parent: &[u8; 4]) -> Option<()> {
        let mut found = false;
        let mut media = false;
        while at < end {
            self.remaining = self.remaining.checked_sub(1)?;
            let header = read::<8>(self.file, at)?;
            let kind = &header[4..];
            let mut body = at + 8;
            let size = match u32::from_be_bytes(header[..4].try_into().ok()?) {
                0 => end - at,
                1 => {
                    body += 8;
                    u64::from_be_bytes(read(self.file, at + 8)?)
                }
                n => u64::from(n),
            };
            let next = at.checked_add(size)?;
            if next < body || next > end {
                return None;
            }
            match (parent, kind) {
                (b"root", b"ftyp")
                    if at != 0 || next - body < 8 || !(next - body).is_multiple_of(4) =>
                {
                    return None;
                }
                (b"root", b"mdat") => media |= next > body,
                (b"root", b"moov") | (b"moov", b"trak") | (b"trak", b"mdia") => {
                    if found && kind != b"trak" {
                        return None;
                    }
                    self.inspect(body, next, kind.try_into().ok()?)?;
                    found = true;
                }
                (b"mdia", b"hdlr") => {
                    if found || next - body < 24 || &read::<4>(self.file, body + 8)? != b"soun" {
                        return None;
                    }
                    found = true;
                }
                _ => {}
            }
            at = next;
        }
        (found && (parent != b"root" || media)).then_some(())
    }
}

fn mp4(file: &File, len: u64) -> Option<&'static str> {
    Boxes {
        file,
        remaining: 2048,
    }
    .inspect(0, len, b"root")?;
    Some("audio/mp4")
}
