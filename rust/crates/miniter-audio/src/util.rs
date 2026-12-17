pub use muxfin::demux::media::{open_mss_from_path, probe};
use std::path::Path;
use symphonia::core::io::MediaSourceStream;

pub fn open_mss_from_bytes(
    bytes: &[u8],
    extension_hint: Option<&str>,
) -> (MediaSourceStream<'static>, Option<String>) {
    muxfin::demux::media::open_mss_from_bytes(bytes.to_vec(), extension_hint)
}

pub fn is_image_extension(ext: Option<&str>) -> bool {
    match ext.map(|e| e.to_lowercase()).as_deref() {
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" | "tif") => true,
        _ => false,
    }
}

pub fn is_image_file(path: &Path) -> bool {
    is_image_extension(path.extension().and_then(|e| e.to_str()))
}

pub fn is_video_only_extension(ext: Option<&str>) -> bool {
    matches!(ext.map(|e| e.to_lowercase()).as_deref(), Some("ivf"))
}
