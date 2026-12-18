//! What a file is by its content, whatever its name says, and whether a video has sound.
//!
//! Both are read from the file's own bytes: the format from its first few, the sound from the list
//! of tracks in the container. Nothing is decoded and no other program is asked, so the answers are
//! the same on every system.

use std::io::{self, Read, Seek, SeekFrom};

/// Bytes from the start of a file that are enough to tell its format.
pub const HEAD_LEN: u64 = 4096;
/// Elements looked at in one container, so that a damaged file cannot keep a thread busy.
const ELEMENTS_MAX: usize = 1 << 16;
/// How deep the parts of a container that lead to its tracks are nested.
const DEPTH_MAX: usize = 4;

/// The containers whose tracks can be listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Container {
    /// MP4, MOV and 3GP: nested boxes.
    Iso,
    /// MKV and WebM: EBML elements.
    Matroska,
    /// AVI: RIFF chunks.
    Riff,
}

/// A file format.
#[derive(Debug, PartialEq, Eq)]
pub struct Format {
    name: &'static str,
    extensions: &'static [&'static str],
    container: Option<Container>,
    video: bool,
}

impl Format {
    /// Its usual name ("PNG").
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Whether it is a video format.
    pub const fn is_video(&self) -> bool {
        self.video
    }

    /// Whether a file of this format usually has `extension` (no period, any letter case).
    pub fn has_extension(&self, extension: &str) -> bool {
        self.extensions
            .iter()
            .any(|known| known.eq_ignore_ascii_case(extension))
    }
}

const fn still(name: &'static str, extensions: &'static [&'static str]) -> Format {
    Format {
        name,
        extensions,
        container: None,
        video: false,
    }
}

const fn video(
    name: &'static str,
    extensions: &'static [&'static str],
    container: Option<Container>,
) -> Format {
    Format {
        name,
        extensions,
        container,
        video: true,
    }
}

static PNG: Format = still("PNG", &["png", "apng"]);
static JPG: Format = still("JPG", &["jpg", "jpeg", "jpe", "jfif"]);
static GIF: Format = still("GIF", &["gif"]);
static WEBP: Format = still("WebP", &["webp"]);
static BMP: Format = still("BMP", &["bmp", "dib"]);
static TIFF: Format = still("TIFF", &["tif", "tiff"]);
static AVIF: Format = still("AVIF", &["avif", "avifs"]);
static HEIC: Format = still("HEIC", &["heic", "heif", "hif"]);
static JXL: Format = still("JPEG XL", &["jxl"]);
static PSD: Format = still("PSD", &["psd", "psb"]);
static MP4: Format = video("MP4", &["mp4", "m4v"], Some(Container::Iso));
static MOV: Format = video("MOV", &["mov", "qt"], Some(Container::Iso));
static THREE_GP: Format = video("3GP", &["3gp", "3g2"], Some(Container::Iso));
static MKV: Format = video("MKV", &["mkv", "mk3d"], Some(Container::Matroska));
static WEBM: Format = video("WebM", &["webm"], Some(Container::Matroska));
static AVI: Format = video("AVI", &["avi"], Some(Container::Riff));
static FLV: Format = video("FLV", &["flv"], None);

/// Formats told by fixed bytes at the start of the file.
static SIGNATURES: &[(&[u8], &Format)] = &[
    (b"\x89PNG\r\n\x1a\n", &PNG),
    (b"\xff\xd8\xff", &JPG),
    (b"GIF87a", &GIF),
    (b"GIF89a", &GIF),
    (b"\0\0\0\x0cJXL \r\n\x87\n", &JXL),
    (b"\xff\x0a", &JXL),
    (b"8BPS", &PSD),
    (b"FLV\x01", &FLV),
];

/// The format of a file that starts with `head` ([`HEAD_LEN`] bytes, or the whole of a shorter
/// file) and has `extension`; `None` for one not known here. Formats that others are built on are left
/// out, as their bytes do not say which it is (an M4A song is an MP4), or are known only by their
/// own extension (a camera's raw files are TIFFs).
pub fn identify(head: &[u8], extension: &str) -> Option<&'static Format> {
    if let Some((_, format)) = SIGNATURES.iter().find(|(magic, _)| head.starts_with(magic)) {
        return Some(format);
    }
    let at = |from: usize, len: usize| head.get(from..from + len).unwrap_or_default();
    if head.starts_with(b"RIFF") {
        return match at(8, 4) {
            b"WEBP" => Some(&WEBP),
            b"AVI " => Some(&AVI),
            _ => None,
        };
    }
    if head.starts_with(b"\x1a\x45\xdf\xa3") {
        // The header says which of the two it is, in its first few bytes.
        let start = &head[..head.len().min(64)];
        let has = |kind: &[u8]| start.windows(kind.len()).any(|w| w == kind);
        return if has(b"webm") {
            Some(&WEBM)
        } else {
            has(b"matroska").then_some(&MKV)
        };
    }
    // "BM", then the file's size and four bytes that are always zero.
    if head.starts_with(b"BM") && at(6, 4) == [0; 4] {
        return Some(&BMP);
    }
    if matches!(at(0, 4), b"II*\0" | b"MM\0*") {
        return TIFF.has_extension(extension).then_some(&TIFF);
    }
    match at(4, 4) {
        b"ftyp" => match at(8, 4) {
            b"avif" | b"avis" => Some(&AVIF),
            b"heic" | b"heix" | b"hevc" | b"heim" | b"heis" | b"mif1" | b"msf1" => Some(&HEIC),
            b"qt  " => Some(&MOV),
            [b'3', b'g', ..] => Some(&THREE_GP),
            b"isom" | b"iso2" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"avc1"
            | b"M4V " | b"MSNV" | b"dash" => Some(&MP4),
            _ => None,
        },
        // QuickTime files from before the "ftyp" box.
        b"moov" | b"wide" => Some(&MOV),
        _ => None,
    }
}

/// Whether the video in `file`, of `format`, has sound; `None` when its tracks cannot be listed.
pub fn has_audio(format: &Format, file: &mut (impl Read + Seek)) -> Option<bool> {
    let tracks = match format.container? {
        Container::Iso => list_tracks(&IsoBoxes, file),
        Container::Matroska => list_tracks(&Ebml, file),
        Container::Riff => list_tracks(&RiffChunks, file),
    };
    tracks
        .ok()
        .filter(|tracks| tracks.any)
        .map(|tracks| tracks.audio)
}

/// What was found of a container's tracks.
#[derive(Clone, Copy, Debug, Default)]
struct Tracks {
    any: bool,
    audio: bool,
}

/// What an element of a container is.
enum Role {
    /// It holds others on the way to the tracks.
    Holds,
    /// It says what one track is: sound, or something else.
    Track { audio: bool },
    /// The tracks end here: what follows need not be looked at.
    End,
    /// Anything else, skipped.
    Other,
}

/// An element of a container: its role, and where its content is.
struct Element {
    role: Role,
    body: u64,
    end: u64,
}

/// How the elements of one kind of container are laid out.
trait Layout {
    /// The element at `at`, inside one that ends at `end` and is `depth` deep.
    fn element<F: Read + Seek>(
        &self,
        file: &mut F,
        at: u64,
        end: u64,
        depth: usize,
    ) -> io::Result<Element>;
}

fn malformed() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn read_at<const N: usize>(file: &mut (impl Read + Seek), at: u64) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn list_tracks(layout: &impl Layout, file: &mut (impl Read + Seek)) -> io::Result<Tracks> {
    let end = file.seek(SeekFrom::End(0))?;
    let mut tracks = Tracks::default();
    let mut left = ELEMENTS_MAX;
    walk(layout, file, (0, end), 0, &mut left, &mut tracks)?;
    Ok(tracks)
}

/// Looks through the elements of `span`, and those inside the ones that lead to the tracks. Returns
/// whether the tracks ended in it.
fn walk<F: Read + Seek>(
    layout: &impl Layout,
    file: &mut F,
    (mut at, end): (u64, u64),
    depth: usize,
    left: &mut usize,
    tracks: &mut Tracks,
) -> io::Result<bool> {
    while at < end {
        *left = left.checked_sub(1).ok_or_else(malformed)?;
        let element = layout.element(file, at, end, depth)?;
        // Each one ends after it starts, so this ends too.
        if element.body <= at || element.end < element.body || element.end > end {
            return Err(malformed());
        }
        match element.role {
            Role::Holds if depth < DEPTH_MAX => {
                let inside = (element.body, element.end);
                if walk(layout, file, inside, depth + 1, left, tracks)? {
                    return Ok(true);
                }
            }
            Role::Track { audio } => {
                tracks.any = true;
                tracks.audio |= audio;
            }
            Role::End => return Ok(true),
            Role::Holds | Role::Other => {}
        }
        at = element.end;
    }
    Ok(false)
}

/// MP4's boxes: `moov` holds a `trak` for each track, whose `mdia` has an `hdlr` that names its
/// kind.
struct IsoBoxes;

impl Layout for IsoBoxes {
    fn element<F: Read + Seek>(
        &self,
        file: &mut F,
        at: u64,
        end: u64,
        depth: usize,
    ) -> io::Result<Element> {
        // Some files end in a few bytes that are no box.
        if end - at < 8 {
            return Ok(Element {
                role: Role::End,
                body: end,
                end,
            });
        }
        let [a, b, c, d, kind @ ..] = read_at::<8>(file, at)?;
        let (header, size) = match u64::from(u32::from_be_bytes([a, b, c, d])) {
            // It goes on to the end.
            0 => (8, end - at),
            // The size follows, in 64 bits.
            1 => (16, u64::from_be_bytes(read_at(file, at + 8)?)),
            size => (8, size),
        };
        let body = at + header;
        let role = match (depth, &kind) {
            (0, b"moov") | (1, b"trak") | (2, b"mdia") => Role::Holds,
            // The kind comes after 8 bytes of flags.
            (3, b"hdlr") => Role::Track {
                audio: read_at::<4>(file, body + 8)? == *b"soun",
            },
            _ => Role::Other,
        };
        Ok(Element {
            role,
            body,
            end: at.checked_add(size).ok_or_else(malformed)?,
        })
    }
}

/// Matroska's elements: the segment holds the tracks, each entry of which has a type.
struct Ebml;

impl Ebml {
    const SEGMENT: u64 = 0x1853_8067;
    const CLUSTER: u64 = 0x1F43_B675;
    const TRACKS: u64 = 0x1654_AE6B;
    const TRACK_ENTRY: u64 = 0xAE;
    const TRACK_TYPE: u64 = 0x83;
    const AUDIO: u8 = 2;

    /// A number whose first byte says how long it is, with that mark left in, and its length.
    fn number(file: &mut (impl Read + Seek), at: u64) -> io::Result<(u64, u32)> {
        let [first] = read_at::<1>(file, at)?;
        let len = first.leading_zeros() + 1;
        if len > 8 {
            return Err(malformed());
        }
        let mut rest = [0; 7];
        let rest = &mut rest[..len as usize - 1];
        file.read_exact(rest)?;
        let value = rest
            .iter()
            .fold(u64::from(first), |value, b| value << 8 | u64::from(*b));
        Ok((value, len))
    }
}

impl Layout for Ebml {
    fn element<F: Read + Seek>(
        &self,
        file: &mut F,
        at: u64,
        end: u64,
        _: usize,
    ) -> io::Result<Element> {
        let (id, id_len) = Self::number(file, at)?;
        let (size, size_len) = Self::number(file, at + u64::from(id_len))?;
        let body = at + u64::from(id_len) + u64::from(size_len);
        // Without the mark of its length. All ones: not known, as in a recording still going on.
        let mask = (1 << (7 * size_len)) - 1;
        let size = size & mask;
        let role = match id {
            Self::SEGMENT | Self::TRACKS | Self::TRACK_ENTRY => Role::Holds,
            // The pictures and the sound themselves, which come after the list of tracks.
            Self::CLUSTER => Role::End,
            Self::TRACK_TYPE => Role::Track {
                audio: read_at::<1>(file, body)? == [Self::AUDIO],
            },
            _ => Role::Other,
        };
        let open_ended = matches!(id, Self::SEGMENT | Self::CLUSTER);
        let stop = if open_ended {
            // A segment cut off or not finished still has its tracks at the start.
            body.saturating_add(if size == mask { u64::MAX } else { size })
                .min(end)
        } else {
            body.checked_add(size).ok_or_else(malformed)?
        };
        Ok(Element {
            role,
            body,
            end: stop,
        })
    }
}

/// AVI's chunks: the list `hdrl` holds a list `strl` for each stream, with a header `strh`.
struct RiffChunks;

impl Layout for RiffChunks {
    fn element<F: Read + Seek>(
        &self,
        file: &mut F,
        at: u64,
        end: u64,
        _: usize,
    ) -> io::Result<Element> {
        if end - at < 12 {
            return Ok(Element {
                role: Role::End,
                body: end,
                end,
            });
        }
        let bytes = read_at::<12>(file, at)?;
        let (id, kind) = (&bytes[..4], &bytes[8..]);
        let size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let (role, body) = match (id, kind) {
            (b"RIFF", _) | (b"LIST", b"hdrl" | b"strl") => (Role::Holds, at + 12),
            (b"LIST", b"movi") => (Role::End, at + 12),
            (b"strh", kind) => (
                Role::Track {
                    audio: kind == b"auds",
                },
                at + 8,
            ),
            _ => (Role::Other, at + 8),
        };
        // Chunks start at even places; the file itself can be cut off.
        let stop = (at + 8 + u64::from(size) + u64::from(size % 2)).min(end);
        Ok(Element {
            role,
            body,
            end: stop,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn name_of(head: &[u8]) -> Option<&'static str> {
        identify(head, "tif").map(Format::name)
    }

    #[test]
    fn formats_are_told_by_their_first_bytes() {
        for (head, name) in [
            (&b"\x89PNG\r\n\x1a\n\0\0"[..], Some("PNG")),
            (b"\xff\xd8\xff\xe0\0\0", Some("JPG")),
            (b"GIF89a\0\0", Some("GIF")),
            (b"RIFF\0\0\0\0WEBPVP8 ", Some("WebP")),
            (b"RIFF\0\0\0\0AVI LIST", Some("AVI")),
            (b"RIFF\0\0\0\0WAVEfmt ", None),
            (b"\0\0\0\x20ftypisom\0\0", Some("MP4")),
            (b"\0\0\0\x20ftypqt  \0\0", Some("MOV")),
            (b"\0\0\0\x20ftypavif\0\0", Some("AVIF")),
            (b"\0\0\0\x20ftypM4A \0\0", None),
            (b"\x1a\x45\xdf\xa3\x9f\x42\x82\x84webm", Some("WebM")),
            (b"\x1a\x45\xdf\xa3\xa3\x42\x82\x88matroska", Some("MKV")),
            (b"BM\x36\0\0\0\0\0\0\0\x36\0", Some("BMP")),
            (b"BMW sold 3 cars", None),
            (b"II*\0\x08\0\0\0", Some("TIFF")),
            (b"plain text", None),
            (b"", None),
        ] {
            assert_eq!(name_of(head), name, "{head:?}");
        }
        assert!(identify(b"II*\0\x08\0\0\0", "nef").is_none(), "a raw file");
        assert!(JPG.has_extension("JPEG") && !JPG.has_extension("png"));
    }

    fn iso_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = u32::try_from(body.len() + 8).unwrap();
        [&size.to_be_bytes()[..], kind, body].concat()
    }

    fn mp4(tracks: &[&[u8; 4]]) -> Vec<u8> {
        let tracks: Vec<u8> = tracks
            .iter()
            .flat_map(|kind| {
                let hdlr = iso_box(b"hdlr", &[&[0; 8][..], &kind[..], &[0; 13]].concat());
                iso_box(b"trak", &iso_box(b"mdia", &hdlr))
            })
            .collect();
        [
            iso_box(b"ftyp", b"isom\0\0\0\0"),
            iso_box(b"mdat", &[7; 50]),
            iso_box(b"moov", &tracks),
        ]
        .concat()
    }

    fn ebml(id: &[u8], body: &[u8]) -> Vec<u8> {
        let size = 0x4000 | u16::try_from(body.len()).unwrap();
        [id, &size.to_be_bytes(), body].concat()
    }

    fn mkv(tracks: &[u8]) -> Vec<u8> {
        let entries: Vec<u8> = tracks
            .iter()
            .flat_map(|kind| ebml(b"\xae", &ebml(b"\x83", &[*kind])))
            .collect();
        // A segment whose size is not known, as in a live recording.
        let mut file = ebml(b"\x1a\x45\xdf\xa3", b"\x42\x82\x88matroska");
        file.extend(b"\x18\x53\x80\x67\xff");
        file.extend(ebml(b"\x16\x54\xae\x6b", &entries));
        file.extend(b"\x1f\x43\xb6\x75\xff\x01\x02\x03");
        file
    }

    fn riff(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = u32::try_from(body.len()).unwrap();
        [&id[..], &size.to_le_bytes(), body].concat()
    }

    fn avi(tracks: &[&[u8; 4]]) -> Vec<u8> {
        let streams: Vec<u8> = tracks
            .iter()
            .flat_map(|kind| {
                let header = riff(b"strh", &[&kind[..], &[0; 52]].concat());
                riff(b"LIST", &[&b"strl"[..], &header].concat())
            })
            .collect();
        let headers = riff(b"LIST", &[&b"hdrl"[..], &streams].concat());
        let frames = riff(b"LIST", b"movi00dc");
        riff(b"RIFF", &[&b"AVI "[..], &headers, &frames].concat())
    }

    fn sound(format: &Format, file: Vec<u8>) -> Option<bool> {
        has_audio(format, &mut Cursor::new(file))
    }

    #[test]
    fn a_video_has_sound_when_one_of_its_tracks_is_audio() {
        assert_eq!(sound(&MP4, mp4(&[b"vide", b"soun"])), Some(true));
        assert_eq!(sound(&MP4, mp4(&[b"vide"])), Some(false));
        assert_eq!(sound(&MKV, mkv(&[1, 2])), Some(true));
        assert_eq!(sound(&MKV, mkv(&[1])), Some(false));
        assert_eq!(sound(&AVI, avi(&[b"vids", b"auds"])), Some(true));
        assert_eq!(sound(&AVI, avi(&[b"vids"])), Some(false));
        assert_eq!(sound(&FLV, b"FLV\x01".to_vec()), None, "not read");
        assert_eq!(sound(&PNG, Vec::new()), None);
    }

    /// Every file cut short, and every byte of the headers changed: an answer or none, but no panic
    /// and no endless loop.
    #[test]
    fn damaged_files_are_survived() {
        for (format, file) in [
            (&MP4, mp4(&[b"vide", b"soun"])),
            (&MKV, mkv(&[1, 2])),
            (&AVI, avi(&[b"vids", b"auds"])),
        ] {
            for len in 0..file.len() {
                let _ = sound(format, file[..len].to_vec());
            }
            for at in 0..file.len() {
                for value in [0, 1, 0x7f, 0xff] {
                    let mut broken = file.clone();
                    broken[at] = value;
                    let _ = sound(format, broken);
                }
            }
        }
    }
}
