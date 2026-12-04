//! Encoding through VAAPI. The compositor draws a screen into a buffer
//! of ours; this has VAAPI take that buffer as it is, turn it into NV12
//! there, and encode that. No picture comes to the CPU.
//!
//! `ffmpeg-next` knows nothing of hardware frames, so this is where the
//! crate is left for FFmpeg itself, and the only unsafe code there is
//! around encoding.

use std::collections::HashMap;
use std::ffi::{CString, c_void};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Arc;

use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::picture::Type;
use ffmpeg_next::util::frame::video::Video;
use ffmpeg_next::{Dictionary, Packet, Rational, codec, encoder, filter};

use super::{Codec, Quality, even, placed};
use crate::capture::wayland::XRGB;
use crate::capture::{GpuBuffer, Picture};

/// Ticks of the clock pictures are timed by, as video usually is.
pub const TICKS: i32 = 90_000;
/// Seconds between pictures a player can start from, which is how
/// finely a file can be skipped through.
const KEY_EVERY: u32 = 2;

fn averror(what: &str, code: i32) -> String {
    format!("{what}: {}", ffmpeg::Error::from(code))
}

/// A reference to something of FFmpeg's, given back when this goes.
struct Reference(*mut ffi::AVBufferRef);

impl Drop for Reference {
    fn drop(&mut self) {
        // SAFETY: this holds one reference, which is not used after this.
        unsafe { ffi::av_buffer_unref(&mut self.0) };
    }
}

fn open_device(node: &Path) -> Result<Reference, String> {
    let name =
        CString::new(node.to_string_lossy().as_bytes()).map_err(|error| error.to_string())?;
    let mut device = null_mut();
    // SAFETY: the out-pointer and the string live through the call.
    let code = unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut device,
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            name.as_ptr(),
            null_mut(),
            0,
        )
    };
    match code {
        0 => Ok(Reference(device)),
        code => Err(averror(
            &format!("opening VAAPI on {}", node.display()),
            code,
        )),
    }
}

/// A description of surfaces of the screen's size, to take buffers in as.
fn surfaces(device: &Reference, (width, height): (u32, u32)) -> Result<Reference, String> {
    // SAFETY: a new context, filled in before it is initialised; on an
    // error it is given back by `Reference`.
    unsafe {
        let frames = Reference(ffi::av_hwframe_ctx_alloc(device.0));
        if frames.0.is_null() {
            return Err("out of memory".to_owned());
        }
        let context = (*frames.0).data.cast::<ffi::AVHWFramesContext>();
        (*context).format = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI;
        (*context).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_BGR0;
        (*context).width = width as i32;
        (*context).height = height as i32;
        match ffi::av_hwframe_ctx_init(frames.0) {
            0 => Ok(frames),
            code => Err(averror("making surfaces", code)),
        }
    }
}

/// Has VAAPI take a buffer as a surface.
fn import(buffer: &GpuBuffer, frames: &Reference, size: (u32, u32)) -> Result<Video, String> {
    // SAFETY: the description is written within the buffer allocated for
    // it, which the frame then owns. FFmpeg opens the descriptor while
    // mapping and holds on to what it opened, so `buffer` need not outlive
    // this; the caller keeps it anyway, for the compositor's use.
    unsafe {
        let length = size_of::<ffi::AVDRMFrameDescriptor>();
        let holder = ffi::av_buffer_allocz(length);
        if holder.is_null() {
            return Err("out of memory".to_owned());
        }
        let description = (*holder).data.cast::<ffi::AVDRMFrameDescriptor>();
        (*description).nb_objects = 1;
        (*description).objects[0].fd = buffer.fd.as_raw_fd();
        (*description).objects[0].size = buffer.length as usize;
        (*description).objects[0].format_modifier = 0;
        (*description).nb_layers = 1;
        let layer = &mut (*description).layers[0];
        layer.format = XRGB;
        layer.nb_planes = 1;
        layer.planes[0].object_index = 0;
        layer.planes[0].offset = buffer.offset as isize;
        layer.planes[0].pitch = buffer.stride as isize;

        let mut source = Video::empty();
        let raw = source.as_mut_ptr();
        (*raw).format = ffi::AVPixelFormat::AV_PIX_FMT_DRM_PRIME as i32;
        (*raw).width = size.0 as i32;
        (*raw).height = size.1 as i32;
        (*raw).data[0] = description.cast();
        (*raw).buf[0] = holder;

        let mut mapped = Video::empty();
        let target = mapped.as_mut_ptr();
        (*target).format = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI as i32;
        (*target).hw_frames_ctx = ffi::av_buffer_ref(frames.0);
        let read = ffi::AV_HWFRAME_MAP_READ as i32;
        match ffi::av_hwframe_map(target, raw, read) {
            0 => Ok(mapped),
            code => Err(averror("taking in a buffer", code)),
        }
    }
}

/// What turns a surface of the screen into a frame to encode: NV12 in
/// BT.709, scaled and given borders only when the screen changed size.
fn graph(from: (u32, u32), into: (u32, u32), frames: &Reference) -> Result<filter::Graph, String> {
    let failed = |error: ffmpeg::Error| format!("the scaler: {error}");
    let mut graph = filter::Graph::new();
    let source = filter::find("buffer").ok_or("FFmpeg has no buffer filter")?;
    let sink = filter::find("buffersink").ok_or("FFmpeg has no buffersink filter")?;
    // SAFETY: the filter belongs to the graph. It has to hear of the
    // surfaces before it starts, which `Graph::add` gives no moment for;
    // the parameters are read by the call, which takes a reference of its
    // own to the surfaces.
    unsafe {
        let name = c"in";
        let input =
            ffi::avfilter_graph_alloc_filter(graph.as_mut_ptr(), source.as_ptr(), name.as_ptr());
        let parameters = ffi::av_buffersrc_parameters_alloc();
        if input.is_null() || parameters.is_null() {
            return Err("out of memory".to_owned());
        }
        (*parameters).format = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI as i32;
        (*parameters).width = from.0 as i32;
        (*parameters).height = from.1 as i32;
        (*parameters).time_base = ffi::AVRational { num: 1, den: TICKS };
        (*parameters).hw_frames_ctx = frames.0;
        let code = ffi::av_buffersrc_parameters_set(input, parameters);
        ffi::av_free(parameters.cast::<c_void>());
        if code < 0 {
            return Err(averror("the scaler", code));
        }
        let code = ffi::avfilter_init_str(input, std::ptr::null());
        if code < 0 {
            return Err(averror("the scaler", code));
        }
    }
    graph.add(&sink, "out", "").map_err(failed)?;
    let (x, y, width, height) = placed(from, into);
    let scale = format!(
        "scale_vaapi=w={width}:h={height}:format=nv12:out_color_matrix=bt709:out_range=limited"
    );
    let chain = match (width, height) == into {
        true => scale,
        false => format!("{scale},pad_vaapi=w={}:h={}:x={x}:y={y}", into.0, into.1),
    };
    graph
        .output("in", 0)
        .and_then(|parser| parser.input("out", 0))
        .and_then(|parser| parser.parse(&chain))
        .map_err(failed)?;
    graph.validate().map_err(failed)?;
    Ok(graph)
}

/// Opens an encoder for what comes out of `graph`.
fn open(
    codec: Codec,
    quality: Quality,
    fps: u32,
    size: (u32, u32),
    graph: &mut filter::Graph,
) -> Result<encoder::Video, String> {
    let name = match codec {
        Codec::H264 => "h264_vaapi",
        Codec::Hevc => "hevc_vaapi",
    };
    let failed = |error: ffmpeg::Error| format!("{name}: {error}");
    let found = encoder::find_by_name(name).ok_or_else(|| format!("FFmpeg has no {name}"))?;
    let context = codec::context::Context::new_with_codec(found);
    let mut video = context.encoder().video().map_err(failed)?;
    video.set_width(size.0);
    video.set_height(size.1);
    video.set_format(Pixel::VAAPI);
    video.set_time_base(Rational::new(1, TICKS));
    video.set_frame_rate(Some(Rational::new(fps as i32, 1)));
    video.set_max_b_frames(0);
    video.set_gop(fps * KEY_EVERY);
    video.set_global_quality(quality.quantiser(codec));
    // What describes the stream (its parameter sets) is left in the first
    // packet, for the file to take from there, and not asked for apart.
    // What FFmpeg would write apart is what it asked the driver for, which
    // need not be what the driver did: Mesa's radeonsi encodes H.265 by
    // parameter sets of its own, and writes those into the stream, so a
    // file described by FFmpeg's could not be decoded.
    // SAFETY: the context is alive, not yet opened, and only written to
    // here while it is borrowed. The sink was configured by `validate`;
    // what it answers is borrowed, and the context takes a reference of
    // its own.
    unsafe {
        let context = video.as_mut_ptr();
        (*context).color_primaries = ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*context).color_trc = ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        (*context).colorspace = ffi::AVColorSpace::AVCOL_SPC_BT709;
        (*context).color_range = ffi::AVColorRange::AVCOL_RANGE_MPEG;
        let mut sink = graph.get("out").ok_or("the scaler has no end")?;
        let surfaces = ffi::av_buffersink_get_hw_frames_ctx(sink.as_mut_ptr());
        (*context).hw_frames_ctx = ffi::av_buffer_ref(surfaces);
    }
    let mut options = Dictionary::new();
    options.set("rc_mode", "CQP");
    if codec == Codec::H264 {
        options.set("profile", "high");
    }
    video.open_as_with(found, options).map_err(failed)
}

/// The first render node there is, which is the one the compositor uses
/// on all but machines with two GPUs.
fn first_node() -> Result<PathBuf, String> {
    let nodes = std::fs::read_dir("/dev/dri").map_err(|error| format!("/dev/dri: {error}"))?;
    let mut nodes: Vec<_> = nodes
        .filter_map(Result::ok)
        .map(|node| node.path())
        .filter(|node| node.to_string_lossy().contains("renderD"))
        .collect();
    nodes.sort();
    nodes
        .into_iter()
        .next()
        .ok_or("there is no GPU to encode on".to_owned())
}

/// What this machine can encode in, tried out on its first GPU. An error
/// says why there is nothing at all.
pub fn codecs() -> Result<Vec<Codec>, String> {
    ffmpeg::init().map_err(|error| error.to_string())?;
    ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Fatal);
    let device = open_device(&first_node()?)?;
    let size = (640, 360);
    let frames = surfaces(&device, size)?;
    let mut last = String::new();
    let mut found = Vec::new();
    for codec in Codec::ALL {
        let opened = graph(size, size, &frames)
            .and_then(|mut graph| open(codec, Quality::default(), 30, size, &mut graph));
        match opened {
            Ok(_) => found.push(codec),
            Err(error) => last = error,
        }
    }
    ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Error);
    match found.is_empty() {
        true => Err(format!("the GPU encodes neither H.264 nor H.265 ({last})")),
        false => Ok(found),
    }
}

pub struct Encoder {
    encoder: encoder::Video,
    size: (u32, u32),
    device: Reference,
    /// What takes in surfaces of the size the screen has now.
    frames: Reference,
    graph: filter::Graph,
    from: (u32, u32),
    /// The buffers seen so far, as surfaces, by their ids.
    known: HashMap<u64, Video>,
    /// The last one to come in. Holding on to it keeps the compositor
    /// from drawing into it while it may yet be encoded again.
    current: Option<Arc<GpuBuffer>>,
    first: bool,
    last_pts: i64,
}

impl Encoder {
    /// An encoder for pictures like this one, at its size for as long as
    /// it goes on.
    pub fn new(
        picture: &Picture,
        codec: Codec,
        quality: Quality,
        fps: u32,
    ) -> Result<Self, String> {
        ffmpeg::init().map_err(|error| error.to_string())?;
        ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Error);
        let device = open_device(&picture.buffer.node)?;
        let from = (picture.width, picture.height);
        let size = even(from);
        let frames = surfaces(&device, from)?;
        let mut graph = graph(from, size, &frames)?;
        let encoder = open(codec, quality, fps.max(1), size, &mut graph)?;
        let mut encoder = Self {
            encoder,
            size,
            device,
            frames,
            graph,
            from,
            known: HashMap::new(),
            current: None,
            first: true,
            last_pts: -1,
        };
        encoder.update(picture)?;
        Ok(encoder)
    }

    /// What is encoded, for the file to describe it.
    pub fn context(&self) -> &encoder::Video {
        &self.encoder
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Takes in a new picture. It is read when it is encoded.
    pub fn update(&mut self, picture: &Picture) -> Result<(), String> {
        let from = (picture.width, picture.height);
        if from != self.from {
            self.known.clear();
            self.frames = surfaces(&self.device, from)?;
            self.graph = graph(from, self.size, &self.frames)?;
            self.from = from;
        }
        let buffer = &picture.buffer;
        if !self.known.contains_key(&buffer.id) {
            let surface = import(buffer, &self.frames, from)?;
            self.known.insert(buffer.id, surface);
        }
        self.current = Some(buffer.clone());
        Ok(())
    }

    /// Encodes the last picture taken in, as shown from `pts` in
    /// [`TICKS`] on, and hands over what comes of it. Times that do not
    /// move on are moved on by a tick.
    pub fn encode(&mut self, pts: i64, out: &mut Vec<Packet>) -> Result<(), String> {
        let current = self.current.as_ref().ok_or("no picture yet")?;
        let surface = self.known.get(&current.id).ok_or("no picture yet")?;
        let mut source = self.graph.get("in").ok_or("the scaler has no start")?;
        // SAFETY: both are alive, and with this flag the filter takes a
        // reference of its own and leaves the surface as it is, to be
        // used again. The crate's `add` would empty it.
        let code = unsafe {
            let keep = ffi::AV_BUFFERSRC_FLAG_KEEP_REF as i32;
            ffi::av_buffersrc_add_frame_flags(
                source.as_mut_ptr(),
                surface.as_ptr().cast_mut(),
                keep,
            )
        };
        if code < 0 {
            return Err(averror("scaling", code));
        }
        let mut frame = Video::empty();
        let mut sink = self.graph.get("out").ok_or("the scaler has no end")?;
        let failed = |error: ffmpeg::Error| format!("encoding: {error}");
        sink.sink().frame(&mut frame).map_err(failed)?;
        let pts = pts.max(self.last_pts + 1);
        self.last_pts = pts;
        frame.set_pts(Some(pts));
        frame.set_kind(if self.first { Type::I } else { Type::None });
        self.first = false;
        self.encoder.send_frame(&frame).map_err(failed)?;
        self.drain(out)
    }

    /// Hands over what the encoder still holds, at the end.
    pub fn finish(&mut self, out: &mut Vec<Packet>) -> Result<(), String> {
        self.encoder
            .send_eof()
            .map_err(|error| format!("encoding: {error}"))?;
        self.drain(out)
    }

    fn drain(&mut self, out: &mut Vec<Packet>) -> Result<(), String> {
        loop {
            let mut packet = Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => out.push(packet),
                Err(ffmpeg::Error::Other {
                    errno: ffmpeg::error::EAGAIN,
                })
                | Err(ffmpeg::Error::Eof) => return Ok(()),
                Err(error) => return Err(format!("encoding: {error}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen of another shape is scaled and given borders on the GPU.
    /// Without VAAPI there is nothing to try.
    #[test]
    fn what_does_not_fit_gets_borders_on_the_gpu() {
        ffmpeg::init().unwrap();
        let Ok(device) = first_node().and_then(|node| open_device(&node)) else {
            return;
        };
        let from = (800, 800);
        let into = (640, 360);
        let frames = surfaces(&device, from).unwrap();
        let mut graph = graph(from, into, &frames).unwrap();

        let mut surface = Video::empty();
        // SAFETY: the frame is empty, and the surfaces outlive it.
        let code = unsafe { ffi::av_hwframe_get_buffer(frames.0, surface.as_mut_ptr(), 0) };
        assert_eq!(code, 0);
        surface.set_pts(Some(0));
        graph.get("in").unwrap().source().add(&surface).unwrap();
        let mut out = Video::empty();
        graph.get("out").unwrap().sink().frame(&mut out).unwrap();
        assert_eq!((out.width(), out.height()), into);
    }
}
