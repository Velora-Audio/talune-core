use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAX_MOOV_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BOXES: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trim {
    pub timescale: u32,
    pub priming: u64,
    pub length: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrimFrames {
    pub offset: u64,
    pub length: Option<u64>,
}

impl Trim {
    pub fn frames(&self, sample_rate: u32) -> TrimFrames {
        if self.timescale == 0 || sample_rate == 0 {
            return TrimFrames::default();
        }
        TrimFrames {
            offset: scale(self.priming, sample_rate, self.timescale),
            length: self
                .length
                .map(|length| scale(length, sample_rate, self.timescale)),
        }
    }
}

fn scale(value: u64, numerator: u32, denominator: u32) -> u64 {
    let scaled = u128::from(value) * u128::from(numerator) + u128::from(denominator / 2);
    (scaled / u128::from(denominator)) as u64
}

pub fn trim_from_path(path: &Path) -> Option<Trim> {
    let mut file = File::open(path).ok()?;
    let moov = read_moov(&mut file)?;
    let mut trim = trim_from_moov(&moov).or_else(|| {
        let trak = sound_track(&moov)?;
        let timescale = mdhd_timescale(trak)?;
        Some(Trim {
            timescale,
            priming: 0,
            length: fragment_length(&moov, timescale, 0),
        })
    })?;
    if trim.length.is_none() {
        let default_sample_duration = trex_default_duration(&moov).unwrap_or(0);
        if let Some(fragments) = read_fragments_duration(&mut file, default_sample_duration) {
            if fragments > trim.priming {
                trim.length = Some(fragments - trim.priming);
            }
        }
    }
    if trim.priming == 0 && trim.length.is_none() {
        return None;
    }
    Some(trim)
}

pub fn trim_from_init(init: &[u8]) -> Option<Trim> {
    let moov = read_moov(&mut std::io::Cursor::new(init))?;
    trim_from_moov(&moov)
}

pub fn read_moov(reader: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    for index in 0..MAX_BOXES {
        let mut header = [0u8; 8];
        reader.read_exact(&mut header).ok()?;
        let kind = &header[4..8];
        if index == 0 && kind != b"ftyp" {
            return None;
        }
        let size = u64::from(u32::from_be_bytes(header[..4].try_into().ok()?));
        if size < 8 {
            return None;
        }
        let body_len = if size == 1 {
            let mut large = [0u8; 8];
            reader.read_exact(&mut large).ok()?;
            u64::from_be_bytes(large).checked_sub(16)?
        } else if size == 0 {
            return None;
        } else {
            size - 8
        };
        if kind == b"moov" {
            if body_len > MAX_MOOV_BYTES {
                return None;
            }
            let mut body = vec![0u8; body_len as usize];
            reader.read_exact(&mut body).ok()?;
            return Some(body);
        }
        if kind == b"mdat" || kind == b"moof" {
            return None;
        }
        if body_len > MAX_MOOV_BYTES {
            return None;
        }
        reader.seek(SeekFrom::Current(body_len as i64)).ok()?;
    }
    None
}

pub fn trim_from_moov(moov: &[u8]) -> Option<Trim> {
    let trak = sound_track(moov)?;
    let timescale = mdhd_timescale(trak)?;
    let edit = edit_list(moov, trak, timescale);
    let trim = match edit {
        Some(trim) if trim.priming > 0 => Some(trim),
        _ => itunes_trim(moov, timescale).or(edit),
    };
    trim.map(|trim| trim.with_fragment_length(moov))
}

impl Trim {
    fn with_fragment_length(mut self, moov: &[u8]) -> Self {
        if self.length.is_none() {
            self.length = fragment_length(moov, self.timescale, self.priming);
        }
        self
    }
}

fn fragment_length(moov: &[u8], media: u32, priming: u64) -> Option<u64> {
    let mehd = child(child(moov, b"mvex")?, b"mehd")?;
    let duration = if mehd.first() == Some(&1) {
        u64::from_be_bytes(mehd.get(4..12)?.try_into().ok()?)
    } else {
        u64::from(u32::from_be_bytes(mehd.get(4..8)?.try_into().ok()?))
    };
    let movie = mvhd_timescale(moov)?;
    if duration == 0 || movie == 0 || media == 0 {
        return None;
    }
    Some(scale(duration, media, movie).saturating_sub(priming))
}

fn children(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        if at + 8 > data.len() {
            return None;
        }
        let mut size = u32::from_be_bytes(data[at..at + 4].try_into().ok()?) as usize;
        let kind: [u8; 4] = data[at + 4..at + 8].try_into().ok()?;
        let mut header = 8usize;
        if size == 1 {
            size = u64::from_be_bytes(data.get(at + 8..at + 16)?.try_into().ok()?) as usize;
            header = 16;
        } else if size == 0 {
            size = data.len().saturating_sub(at);
        }
        if size < header {
            return None;
        }
        let end = at.checked_add(size).filter(|end| *end <= data.len())?;
        let body = &data[at + header..end];
        at = end;
        Some((kind, body))
    })
}

fn child<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(data)
        .find(|(found, _)| found == kind)
        .map(|(_, body)| body)
}

fn sound_track(moov: &[u8]) -> Option<&[u8]> {
    children(moov)
        .filter(|(kind, _)| kind == b"trak")
        .map(|(_, trak)| trak)
        .find(|trak| {
            child(trak, b"mdia")
                .and_then(|mdia| child(mdia, b"hdlr"))
                .and_then(|hdlr| hdlr.get(8..12))
                .is_none_or(|handler| handler == b"soun")
        })
}

fn mdhd_timescale(trak: &[u8]) -> Option<u32> {
    let mdhd = child(child(trak, b"mdia")?, b"mdhd")?;
    let at = if mdhd.first() == Some(&1) { 20 } else { 12 };
    Some(u32::from_be_bytes(mdhd.get(at..at + 4)?.try_into().ok()?))
}

fn mvhd_timescale(moov: &[u8]) -> Option<u32> {
    let mvhd = child(moov, b"mvhd")?;
    let at = if mvhd.first() == Some(&1) { 20 } else { 12 };
    Some(u32::from_be_bytes(mvhd.get(at..at + 4)?.try_into().ok()?))
}

fn edit_list(moov: &[u8], trak: &[u8], media: u32) -> Option<Trim> {
    let elst = child(child(trak, b"edts")?, b"elst")?;
    let long = elst.first() == Some(&1);
    let count = u32::from_be_bytes(elst.get(4..8)?.try_into().ok()?) as usize;
    let entry_size = if long { 20 } else { 12 };
    let (duration, media_time) = (0..count.min(64))
        .filter_map(|index| {
            let at = 8 + index * entry_size;
            let entry = elst.get(at..at + entry_size)?;
            if long {
                Some((
                    u64::from_be_bytes(entry[..8].try_into().ok()?),
                    i64::from_be_bytes(entry[8..16].try_into().ok()?),
                ))
            } else {
                Some((
                    u64::from(u32::from_be_bytes(entry[..4].try_into().ok()?)),
                    i64::from(i32::from_be_bytes(entry[4..8].try_into().ok()?)),
                ))
            }
        })
        .find(|(_, media_time): &(u64, i64)| *media_time >= 0)?;
    let movie = u64::from(mvhd_timescale(moov)?);
    let length = (duration > 0 && movie > 0)
        .then(|| (u128::from(duration) * u128::from(media) / u128::from(movie)) as u64);
    Some(Trim {
        timescale: media,
        priming: media_time as u64,
        length,
    })
}

fn itunes_trim(moov: &[u8], media: u32) -> Option<Trim> {
    let meta = child(child(moov, b"udta")?, b"meta")?;
    let meta = if meta.get(4..8) == Some(b"hdlr") {
        meta
    } else {
        meta.get(4..)?
    };
    let text = children(child(meta, b"ilst")?)
        .filter(|(kind, _)| kind == b"----")
        .find_map(|(_, entry)| {
            let name = child(entry, b"name")?;
            if name.get(4..) != Some(b"iTunSMPB") {
                return None;
            }
            std::str::from_utf8(child(entry, b"data")?.get(8..)?).ok()
        })?;
    let mut fields = text
        .split_whitespace()
        .map(|field| u64::from_str_radix(field, 16).ok());
    let _ = fields.next()?;
    let priming = fields.next()??;
    let _padding = fields.next()??;
    let frames = fields.next()??;
    Some(Trim {
        timescale: media,
        priming,
        length: (frames > 0).then_some(frames),
    })
}

fn trex_default_duration(moov: &[u8]) -> Option<u64> {
    let trex = child(child(moov, b"mvex")?, b"trex")?;
    let duration = u32::from_be_bytes(trex.get(12..16)?.try_into().ok()?);
    (duration > 0).then_some(u64::from(duration))
}

fn read_fragments_duration(reader: &mut (impl Read + Seek), trex_default: u64) -> Option<u64> {
    let mut total = 0u64;
    loop {
        let mut header = [0u8; 8];
        if reader.read_exact(&mut header).is_err() {
            break;
        }
        let kind = &header[4..8];
        let size = u64::from(u32::from_be_bytes(header[..4].try_into().ok()?));
        if size < 8 && size != 1 {
            break;
        }
        let body_len = if size == 1 {
            let mut large = [0u8; 8];
            if reader.read_exact(&mut large).is_err() {
                break;
            }
            match u64::from_be_bytes(large).checked_sub(16) {
                Some(len) => len,
                None => break,
            }
        } else {
            size - 8
        };
        if kind == b"moof" && body_len <= MAX_MOOV_BYTES {
            let mut body = vec![0u8; body_len as usize];
            if reader.read_exact(&mut body).is_err() {
                break;
            }
            total = total.saturating_add(moof_duration(&body, trex_default));
        } else if reader.seek(SeekFrom::Current(body_len as i64)).is_err() {
            break;
        }
    }
    (total > 0).then_some(total)
}

fn moof_duration(moof: &[u8], trex_default: u64) -> u64 {
    let mut total = 0u64;
    for (kind, traf) in children(moof) {
        if &kind != b"traf" {
            continue;
        }
        let default_duration = child(traf, b"tfhd")
            .and_then(tfhd_default_duration)
            .unwrap_or(trex_default);
        for (sub_kind, trun) in children(traf) {
            if &sub_kind == b"trun" {
                total = total.saturating_add(trun_duration(trun, default_duration));
            }
        }
    }
    total
}

fn tfhd_default_duration(tfhd: &[u8]) -> Option<u64> {
    if tfhd.len() < 8 {
        return None;
    }
    let flags = u32::from_be_bytes([0, tfhd[1], tfhd[2], tfhd[3]]);
    let mut at = 8usize;
    if flags & 0x01 != 0 {
        at += 8;
    }
    if flags & 0x02 != 0 {
        at += 4;
    }
    if flags & 0x08 != 0 {
        let duration = u32::from_be_bytes(tfhd.get(at..at + 4)?.try_into().ok()?);
        return Some(u64::from(duration));
    }
    None
}

fn trun_duration(trun: &[u8], default_duration: u64) -> u64 {
    if trun.len() < 8 {
        return 0;
    }
    let flags = u32::from_be_bytes([0, trun[1], trun[2], trun[3]]);
    let Some(count_bytes) = trun.get(4..8).and_then(|s| s.try_into().ok()) else {
        return 0;
    };
    let sample_count = u32::from_be_bytes(count_bytes) as usize;
    let mut at = 8usize;
    if flags & 0x01 != 0 {
        at += 4;
    }
    if flags & 0x04 != 0 {
        at += 4;
    }
    if flags & 0x100 == 0 {
        return (sample_count as u64).saturating_mul(default_duration);
    }
    let mut stride = 4usize;
    if flags & 0x200 != 0 {
        stride += 4;
    }
    if flags & 0x400 != 0 {
        stride += 4;
    }
    if flags & 0x800 != 0 {
        stride += 4;
    }
    let mut total = 0u64;
    for index in 0..sample_count {
        let offset = at + index * stride;
        let Some(dur_bytes) = trun.get(offset..offset + 4).and_then(|s| s.try_into().ok()) else {
            break;
        };
        total = total.saturating_add(u64::from(u32::from_be_bytes(dur_bytes)));
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn init(timescale: u32) -> Vec<u8> {
        let mut mdhd = vec![0u8; 12];
        mdhd.extend_from_slice(&timescale.to_be_bytes());
        mdhd.extend_from_slice(&[0; 8]);
        let mut hdlr = vec![0u8; 8];
        hdlr.extend_from_slice(b"soun");
        hdlr.extend_from_slice(&[0; 13]);
        let mdia = [mp4_box(b"mdhd", &mdhd), mp4_box(b"hdlr", &hdlr)].concat();
        let trak = mp4_box(b"trak", &mp4_box(b"mdia", &mdia));
        [mp4_box(b"ftyp", b"iso6mp41"), mp4_box(b"moov", &trak)].concat()
    }

    fn moov(movie: u32, extra: &[u8], tail: &[u8]) -> Vec<u8> {
        let mut mvhd = vec![0u8; 12];
        mvhd.extend_from_slice(&movie.to_be_bytes());
        mvhd.extend_from_slice(&[0; 84]);
        let init = init(44_100);
        let trak = child(child(&init, b"moov").unwrap(), b"trak").unwrap();
        let trak = mp4_box(b"trak", &[extra, trak].concat());
        [mp4_box(b"mvhd", &mvhd), trak, tail.to_vec()].concat()
    }

    fn elst(version: u8, entries: &[(u64, i64)]) -> Vec<u8> {
        let mut body = vec![version, 0, 0, 0];
        body.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for &(duration, media_time) in entries {
            if version == 1 {
                body.extend_from_slice(&duration.to_be_bytes());
                body.extend_from_slice(&media_time.to_be_bytes());
            } else {
                body.extend_from_slice(&(duration as u32).to_be_bytes());
                body.extend_from_slice(&(media_time as i32).to_be_bytes());
            }
            body.extend_from_slice(&[0, 1, 0, 0]);
        }
        mp4_box(b"edts", &mp4_box(b"elst", &body))
    }

    #[test]
    fn edit_list_provides_priming_and_length() {
        for version in [0, 1] {
            let moov = moov(1000, &elst(version, &[(1000, 2048)]), &[]);
            assert_eq!(
                trim_from_moov(&moov),
                Some(Trim {
                    timescale: 44_100,
                    priming: 2048,
                    length: Some(44_100),
                })
            );
        }
    }

    #[test]
    fn empty_edit_is_ignored() {
        let moov = moov(44_100, &elst(0, &[(500, -1), (0, 1024)]), &[]);
        assert_eq!(
            trim_from_moov(&moov),
            Some(Trim {
                timescale: 44_100,
                priming: 1024,
                length: None,
            })
        );
    }

    #[test]
    fn fragment_duration_fills_a_missing_edit_length() {
        let mut mehd = vec![0u8, 0, 0, 0];
        mehd.extend_from_slice(&44_100u32.to_be_bytes());
        let tail = mp4_box(b"mvex", &mp4_box(b"mehd", &mehd));
        let moov = moov(44_100, &elst(0, &[(0, 2048)]), &tail);
        assert_eq!(
            trim_from_moov(&moov),
            Some(Trim {
                timescale: 44_100,
                priming: 2048,
                length: Some(44_100 - 2048),
            })
        );
    }

    #[test]
    fn edit_length_wins_over_fragment_duration() {
        let mut mehd = vec![0u8, 0, 0, 0];
        mehd.extend_from_slice(&88_200u32.to_be_bytes());
        let tail = mp4_box(b"mvex", &mp4_box(b"mehd", &mehd));
        let moov = moov(44_100, &elst(0, &[(44_100, 2048)]), &tail);
        assert_eq!(
            trim_from_moov(&moov),
            Some(Trim {
                timescale: 44_100,
                priming: 2048,
                length: Some(44_100),
            })
        );
    }

    #[test]
    fn itunes_gapless_tag_is_read() {
        let text = b" 00000000 00000840 000001CA 00000000000AC44 00000000";
        let data = mp4_box(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0][..], text].concat());
        let name = mp4_box(b"name", &[&[0u8; 4][..], b"iTunSMPB"].concat());
        let mean = mp4_box(b"mean", b"\0\0\0\0com.apple.iTunes");
        let entry = mp4_box(b"----", &[mean, name, data].concat());
        let meta = mp4_box(
            b"meta",
            &[
                &[0u8; 4][..],
                &mp4_box(b"hdlr", &[0; 25]),
                &mp4_box(b"ilst", &entry),
            ]
            .concat(),
        );
        let moov = moov(1000, &[], &mp4_box(b"udta", &meta));
        assert_eq!(
            trim_from_moov(&moov),
            Some(Trim {
                timescale: 44_100,
                priming: 2112,
                length: Some(44_100),
            })
        );
    }

    #[test]
    fn frames_scale_to_the_output_rate() {
        let trim = Trim {
            timescale: 22_050,
            priming: 3_042,
            length: Some(44_100),
        };
        assert_eq!(
            trim.frames(44_100),
            TrimFrames {
                offset: 6_084,
                length: Some(88_200),
            }
        );
    }

    #[test]
    fn fixtures_expose_their_edit_lists() {
        let aac = trim_from_path(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/aac-lc.mp4"),
        )
        .expect("aac-lc trim");
        assert_eq!(aac.priming, 1024);
        assert_eq!(aac.length, Some(44_100));
        let he = trim_from_path(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/he-aac.mp4"),
        )
        .expect("he-aac trim");
        assert!(he.priming > 0);
        assert!(he.length.is_some());
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name),
        )
        .expect("fixture")
    }

    fn init_of(bytes: &[u8]) -> &[u8] {
        let mut at = 0usize;
        while at + 8 <= bytes.len() {
            let size = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("size")) as usize;
            if size < 8 || at + size > bytes.len() {
                break;
            }
            if &bytes[at + 4..at + 8] == b"styp" {
                return &bytes[..at];
            }
            at += size;
        }
        panic!("sem styp");
    }

    #[test]
    fn init_trim_comes_from_the_moov() {
        let aac = fixture("aac-lc.mp4");
        let trim = trim_from_init(init_of(&aac)).expect("aac-lc init trim");
        assert_eq!(trim.timescale, 44_100);
        assert_eq!(trim.priming, 1_024);
        assert_eq!(trim.length, Some(44_100));

        let he = fixture("he-aac.mp4");
        let trim = trim_from_init(init_of(&he)).expect("he-aac init trim");
        assert_eq!(trim.priming, 3_042);
        assert_eq!(trim.length, Some(44_100));
    }

    #[test]
    fn flac_init_has_no_trim() {
        let flac = fixture("init.mp4");
        assert_eq!(trim_from_init(&flac), None);
    }
}
