use std::sync::atomic::Ordering;

use crate::decoder::{DecodeError, VideoDecodeSession};
use crate::frame::RgbaFrame;
use miniter_audio::util;
use std::path::Path;

/// Downscale `frame` to fit within (`max_w`, `max_h`) preserving aspect, never
/// upscaling. A zero bound means unbounded on that axis. Thumbnails cross to
/// Kotlin at a few hundred pixels wide, so shrinking in Rust avoids copying
/// full-resolution frames (tens of MB each) across the FFI boundary.
pub fn downscale_to_fit(frame: &RgbaFrame, max_w: u32, max_h: u32) -> RgbaFrame {
    if frame.width == 0 || frame.height == 0 {
        return frame.clone();
    }
    let mut scale = 1.0f64;
    if max_w > 0 {
        scale = scale.min(max_w as f64 / frame.width as f64);
    }
    if max_h > 0 {
        scale = scale.min(max_h as f64 / frame.height as f64);
    }
    if scale >= 1.0 {
        return frame.clone();
    }
    let dst_w = ((frame.width as f64 * scale).round() as u32).max(1);
    let dst_h = ((frame.height as f64 * scale).round() as u32).max(1);
    let data = crate::export_shared::scale_rgba(
        &frame.data,
        frame.width as usize,
        frame.height as usize,
        dst_w as usize,
        dst_h as usize,
    );
    RgbaFrame {
        width: dst_w,
        height: dst_h,
        data,
        pts_us: frame.pts_us,
        color_info: frame.color_info,
    }
}

/// Open a session and seek it near `target_us`. On seek failure the session
/// is reopened fresh so callers always get a stream positioned at a known
/// place (the start) and can decode forward.
fn open_near(
    path: &Path,
    target_us: i64,
    hardware_acceleration: bool,
) -> Result<VideoDecodeSession, DecodeError> {
    let mut session = VideoDecodeSession::open(path, hardware_acceleration)?;
    if target_us > 0 && session.seek_to_time_us(target_us).is_err() {
        session = VideoDecodeSession::open(path, hardware_acceleration)?;
    }
    Ok(session)
}

pub fn extract_thumbnail(
    path: &Path,
    target_us: i64,
    hardware_acceleration: bool,
) -> Result<RgbaFrame, DecodeError> {
    extract_thumbnail_sized(path, target_us, hardware_acceleration, 0, 0)
}

pub fn extract_thumbnail_sized(
    path: &Path,
    target_us: i64,
    hardware_acceleration: bool,
    max_width: u32,
    max_height: u32,
) -> Result<RgbaFrame, DecodeError> {
    if util::is_image_file(path) {
        let frame = load_image_as_frame(path)?;
        return Ok(downscale_to_fit(&frame, max_width, max_height));
    }
    extract_thumbnail_inner(path, target_us, hardware_acceleration, max_width, max_height)
        .or_else(|_| {
            if hardware_acceleration {
                crate::HARDWARE_FALLBACK_OCCURRED.store(true, Ordering::SeqCst);
                extract_thumbnail_inner(path, target_us, false, max_width, max_height)
            } else {
                Err(DecodeError::NoVideoStream)
            }
        })
}

/// Decode forward until a frame at or after `target_us` (or EOS, yielding
/// the last frame seen). A seek can land the decoder mid-GOP, where software
/// decoders error on reference-less P-slices; callers catch that and retry
/// from a fresh sequential session.
fn decode_to_target(
    session: &mut VideoDecodeSession,
    target_us: i64,
) -> Result<Option<RgbaFrame>, DecodeError> {
    let mut last_frame: Option<RgbaFrame> = None;
    loop {
        match session.next_frame()? {
            Some(frame) => {
                if frame.pts_us >= target_us {
                    return Ok(Some(frame));
                }
                last_frame = Some(frame);
            }
            None if session.is_eos() => return Ok(last_frame),
            None => {
                // Decoder not ready yet; retry.
            }
        }
    }
}

fn extract_thumbnail_inner(
    path: &Path,
    target_us: i64,
    hardware_acceleration: bool,
    max_width: u32,
    max_height: u32,
) -> Result<RgbaFrame, DecodeError> {
    let mut session = open_near(path, target_us, hardware_acceleration)?;
    let frame = match decode_to_target(&mut session, target_us) {
        Ok(frame) => frame,
        Err(_) => {
            let mut fresh = VideoDecodeSession::open(path, hardware_acceleration)?;
            decode_to_target(&mut fresh, target_us)?
        }
    };
    frame
        .map(|f| downscale_to_fit(&f, max_width, max_height))
        .ok_or(DecodeError::NoVideoStream)
}

pub fn clear_session_cache() {}

/// Shared target-timestamp computation for N thumbnails over `duration_us`.
///
/// Contract (all platforms must match):
/// - `count == 0` or `duration_us <= 0` → empty
/// - `count == 1` → `[duration_us / 2]` (middle frame, not first)
/// - otherwise → evenly spread inclusive of both ends:
///   `targets[i] = i * duration_us / (count - 1)`
pub fn thumbnail_targets(count: usize, duration_us: i64) -> Vec<i64> {
    if count == 0 || duration_us <= 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![duration_us / 2];
    }
    (0..count as i64)
        .map(|i| (i * duration_us) / (count as i64 - 1))
        .collect()
}

pub fn extract_thumbnails(
    path: &Path,
    count: usize,
    duration_us: i64,
    hardware_acceleration: bool,
) -> Result<Vec<RgbaFrame>, DecodeError> {
    extract_thumbnails_sized(path, count, duration_us, hardware_acceleration, 0, 0)
}

pub fn extract_thumbnails_sized(
    path: &Path,
    count: usize,
    duration_us: i64,
    hardware_acceleration: bool,
    max_width: u32,
    max_height: u32,
) -> Result<Vec<RgbaFrame>, DecodeError> {
    if util::is_image_file(path) {
        let frame = load_image_as_frame(path)?;
        let frame = downscale_to_fit(&frame, max_width, max_height);
        return Ok(vec![frame; count.max(1)]);
    }
    extract_thumbnails_inner(
        path,
        count,
        duration_us,
        hardware_acceleration,
        max_width,
        max_height,
    )
    .or_else(|_| {
        if hardware_acceleration {
            crate::HARDWARE_FALLBACK_OCCURRED.store(true, Ordering::SeqCst);
            extract_thumbnails_inner(path, count, duration_us, false, max_width, max_height)
        } else {
            Err(DecodeError::NoVideoStream)
        }
    })
}

fn extract_thumbnails_inner(
    path: &Path,
    count: usize,
    duration_us: i64,
    hardware_acceleration: bool,
    max_width: u32,
    max_height: u32,
) -> Result<Vec<RgbaFrame>, DecodeError> {
    if count == 0 || duration_us <= 0 {
        return Ok(Vec::new());
    }

    let targets: Vec<i64> = thumbnail_targets(count, duration_us);
    let mut results = Vec::with_capacity(count);

    let mut session = VideoDecodeSession::open(path, hardware_acceleration)?;
    let mut last_pts: Option<i64> = None;
    let mut last_frame: Option<RgbaFrame> = None;

    for &target in &targets {
        // Seek near each target instead of decoding the whole file from the
        // start: targets ascend, so only a far jump needs the seek, and the
        // decode below covers the rest of the (sub-GOP) distance.
        let jump = match last_pts {
            None => target > 0,
            Some(pts) => target < pts || target - pts > 1_500_000,
        };
        if jump {
            // last_frame is kept as the EOS fallback: a seek past the last
            // frame must not lose the fill value for remaining targets.
            if session.seek_to_time_us(target).is_err() {
                session = VideoDecodeSession::open(path, hardware_acceleration)?;
            }
            last_pts = None;
        }

        let frame = match decode_to_target(&mut session, target) {
            Ok(frame) => frame,
            Err(_) => {
                // Seek landed mid-GOP and the decoder rejected it: restart
                // from a fresh sequential session for this target.
                session = VideoDecodeSession::open(path, hardware_acceleration)?;
                last_pts = None;
                decode_to_target(&mut session, target)?
            }
        };
        match frame {
            Some(frame) => {
                last_pts = Some(frame.pts_us);
                results.push(downscale_to_fit(&frame, max_width, max_height));
                last_frame = Some(frame);
            }
            None => {
                if let Some(ref f) = last_frame {
                    let thumb = downscale_to_fit(f, max_width, max_height);
                    while results.len() < count {
                        results.push(thumb.clone());
                    }
                }
                return Ok(results);
            }
        }
        if session.is_eos() && results.len() < count {
            if let Some(ref f) = last_frame {
                let thumb = downscale_to_fit(f, max_width, max_height);
                while results.len() < count {
                    results.push(thumb.clone());
                }
            }
            break;
        }
    }

    Ok(results)
}

fn load_image_as_frame(path: &Path) -> Result<RgbaFrame, DecodeError> {
    let img = image::open(path).map_err(|_e| DecodeError::NoVideoStream)?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    let data = rgba.into_raw();
    Ok(RgbaFrame {
        width,
        height,
        data,
        pts_us: 0,
        color_info: Default::default(),
    })
}

/// Decode an image from in-memory bytes (WASM registered-file path).
/// Shared so native and WASM never diverge on image thumbnails.
pub fn load_image_bytes_as_frame(bytes: &[u8]) -> Result<RgbaFrame, DecodeError> {
    let img = image::load_from_memory(bytes).map_err(|_e| DecodeError::NoVideoStream)?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(RgbaFrame {
        width,
        height,
        data: rgba.into_raw(),
        pts_us: 0,
        color_info: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::thumbnail_targets;

    #[test]
    fn targets_empty_on_zero_inputs() {
        assert!(thumbnail_targets(0, 1_000_000).is_empty());
        assert!(thumbnail_targets(5, 0).is_empty());
        assert!(thumbnail_targets(5, -1).is_empty());
    }

    #[test]
    fn targets_single_is_middle() {
        assert_eq!(thumbnail_targets(1, 1_000_000), vec![500_000]);
        assert_eq!(thumbnail_targets(1, 7), vec![3]);
    }

    #[test]
    fn targets_span_full_range_inclusive() {
        let targets = thumbnail_targets(12, 11_000_000);
        assert_eq!(targets.len(), 12);
        assert_eq!(targets[0], 0);
        assert_eq!(targets[11], 11_000_000);
        for w in targets.windows(2) {
            assert!(w[1] >= w[0]);
        }
    }

    #[test]
    fn targets_two_endpoints() {
        assert_eq!(thumbnail_targets(2, 10_000_000), vec![0, 10_000_000]);
    }
}
