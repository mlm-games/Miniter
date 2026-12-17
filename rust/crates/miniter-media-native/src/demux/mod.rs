pub use muxfin::demux::media::{
    DemuxError, DemuxResult, DemuxedSample, Demuxer, VideoContainer,
    VideoReader as SymphoniaDemuxer, ivf as ivf_demux, ivf::IvfDemuxer, open_demuxer,
    open_demuxer as open_demuxer_with_fallback, open_demuxer_from_reader,
};

pub mod symphonia_demux {
    pub use muxfin::demux::media::{
        VideoReader as SymphoniaDemuxer, codec_name as format_codec_name,
    };
}

pub trait VideoDecoderBackend {
    fn name(&self) -> &'static str;
    fn is_supported(&self, fourcc: u32) -> bool;
    fn decode_frame(
        &mut self,
        data: &[u8],
        pts_us: i64,
        is_sync: bool,
    ) -> Result<Option<crate::RgbaFrame>, DecodeBackendError>;
    fn finish(&mut self) -> Result<Option<crate::RgbaFrame>, DecodeBackendError>;
    fn reset(&mut self);
    fn set_skip_before_pts_us(&mut self, _pts_us: i64) {}
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeBackendError {
    #[error("{0}")]
    Other(String),
}
