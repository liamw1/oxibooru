use crate::api::error::{ApiError, ApiResult};
use crate::config::Config;
use crate::content::{self, flash, jxl, pdf};
use crate::model::enums::{MimeType, PostType};
use ffmpeg_sidecar::child::FfmpegChild;
use ffmpeg_sidecar::command::FfmpegCommand;
use ffmpeg_sidecar::event::{FfmpegEvent, LogLevel};
use ffmpeg_sidecar::iter::FfmpegIterator;
use image::codecs::{gif::GifDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbImage, RgbaImage};
use std::borrow::Cow;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::str::FromStr;
use std::sync::mpsc::{RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use swf::{Tag, Twips};
use tracing::{error, warn};

/// Returns a representative image for the given content.
/// For images, this is simply the decoded image.
/// For videos, `FFmpeg` determines the thumbnail.
/// For Flash media, it is the largest image that can be decoded from the Flash tags.
pub fn representative_image(config: &Config, file_path: &Path, mime_type: MimeType) -> ApiResult<DynamicImage> {
    match mime_type {
        MimeType::Bmp => image(config, file_path, ImageFormat::Bmp),
        MimeType::Gif => image(config, file_path, ImageFormat::Gif),
        MimeType::Jpeg => image(config, file_path, ImageFormat::Jpeg),
        MimeType::Png => image(config, file_path, ImageFormat::Png),
        MimeType::Webp => image(config, file_path, ImageFormat::WebP),
        MimeType::Jxl => jxl::image(config, file_path),
        MimeType::Pdf => pdf::preview_image(file_path),
        MimeType::Swf => flash_image(config, file_path).and_then(|frame| frame.ok_or(ApiError::EmptySwf)),
        MimeType::Avif => ffmpeg_frame(config, file_path, PostType::Image)
            .and_then(|frame| frame.ok_or(ApiError::FfmpegError("Unable to decode AVIF image with FFmpeg".into()))),
        MimeType::Mov | MimeType::Mp4 | MimeType::Webm => {
            ffmpeg_frame(config, file_path, PostType::Video).and_then(|frame| frame.ok_or(ApiError::EmptyVideo))
        }
    }
}

/// Returns if the video at `path` has an audio channel.
pub fn video_has_audio(config: &Config, path: &Path) -> ApiResult<bool> {
    let mut process = FfmpegSubprocess::new(config, path, ["-c", "copy", "-t", "0", "-f", "null", "-"])?;

    let mut errors = Vec::new();
    for event in process.events()? {
        match event {
            FfmpegEvent::ParsedInputStream(stream) if stream.is_audio() => return Ok(true),
            FfmpegEvent::Log(LogLevel::Error | LogLevel::Fatal, err) | FfmpegEvent::Error(err) => errors.push(err),
            _ => {}
        }
    }
    if process.timed_out() {
        Err(ApiError::FfmpegError(FFMPEG_TIMEOUT_MESSAGE.into()))
    } else if errors.is_empty() {
        Ok(false)
    } else {
        Err(ApiError::FfmpegError(errors.join(ERROR_SEPARATOR).into()))
    }
}

/// Returns if the swf at `path` has audio.
pub fn swf_has_audio(path: &Path) -> ApiResult<bool> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let swf_buf = swf::decompress_swf(reader)?;
    let swf = swf::parse_swf(&swf_buf)?;

    Ok(swf.tags.iter().any(|tag| {
        matches!(
            tag,
            Tag::DefineButtonSound(_)
                | Tag::DefineSound(_)
                | Tag::SoundStreamBlock(_)
                | Tag::SoundStreamHead(_)
                | Tag::SoundStreamHead2(_)
                | Tag::StartSound(_)
                | Tag::StartSound2 { .. }
        )
    }))
}

pub fn swf_stage_size(path: &Path) -> ApiResult<Option<(u32, u32)>> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let swf_buf = swf::decompress_swf(reader)?;

    let length = |min: Twips, max: Twips| {
        let twips = i64::from(max.get()) - i64::from(min.get());
        u32::try_from(twips / i64::from(Twips::TWIPS_PER_PIXEL))
            .ok()
            .filter(|&pixels| pixels > 0)
    };
    let stage = swf_buf.header.stage_size();
    Ok(length(stage.x_min, stage.x_max).zip(length(stage.y_min, stage.y_max)))
}

/// Returns the post type based on file content.
/// For image formats that support animation, it checks the file content for multiple frames.
/// For everything else, it just checks the mime type.
pub fn detect_post_type(config: &Config, file_path: &Path, mime_type: MimeType) -> ApiResult<PostType> {
    // Shorthand to return PostType::Animation or PostType::Image based on bool input
    let image_type = |animated: bool| -> PostType { if animated { PostType::Animation } else { PostType::Image } };
    match mime_type {
        MimeType::Avif => avif_is_animated(config, file_path).map(image_type),
        MimeType::Gif => gif_is_animated(config, file_path).map(image_type),
        MimeType::Jxl => jxl::is_animated(config, file_path).map(image_type),
        MimeType::Webp => webp_is_animated(config, file_path).map(image_type),
        MimeType::Bmp | MimeType::Jpeg | MimeType::Png => Ok(PostType::Image),
        MimeType::Mp4 | MimeType::Mov | MimeType::Webm => Ok(PostType::Video),
        MimeType::Swf => Ok(PostType::Flash),
        MimeType::Pdf => Ok(PostType::Document),
    }
}

/// Infers MIME type from magic bytes in `prefix`, the first few hundred bytes in a file.
pub fn infer_mime_type(prefix: &[u8]) -> ApiResult<MimeType> {
    let kind = infer::get(prefix).ok_or(ApiError::MissingContentType)?;
    let mime_type = kind.mime_type();
    MimeType::from_str(mime_type).map_err(|_| ApiError::UnsupportedContentType(Cow::Borrowed(mime_type)))
}

const DEFAULT_FFMPEG_PATH: &str = "/opt/app/ffmpeg";
const ERROR_SEPARATOR: &str = "; ";
const FFMPEG_TIMEOUT_MESSAGE: &str = "FFmpeg timed out decoding file";

struct FfmpegChildState {
    child: FfmpegChild,
    timed_out: bool,
}

/// RAII guard that kills the `FFmpeg` subprocess when dropped, with a watchdog
/// task that kills it early if it runs longer than the configured timeout. This
/// kill is intended to unblock the event iterator if the subprocess stalls for
/// whatever reason.
struct FfmpegSubprocess {
    state: Arc<Mutex<FfmpegChildState>>,
    watchdog_disarm: Option<SyncSender<()>>,
}

impl FfmpegSubprocess {
    fn new<const N: usize>(config: &Config, input: &Path, args: [&str; N]) -> std::io::Result<Self> {
        let ffmpeg_path = config
            .args
            .ffmpeg_path
            .as_deref()
            .unwrap_or(Path::new(DEFAULT_FFMPEG_PATH));

        // Lossy conversion is fine here since filenames are ASCII upload tokens
        let input_str = input.to_string_lossy();
        let child = FfmpegCommand::new_with_path(ffmpeg_path)
            .args(["-nostdin", "-threads", "1"])
            .input(&input_str)
            .args(args)
            .spawn()?;

        let state = Arc::new(Mutex::new(FfmpegChildState {
            child,
            timed_out: false,
        }));
        let (disarm_tx, disarm_rx) = std::sync::mpsc::sync_channel::<()>(1);

        std::thread::spawn({
            let state = Arc::clone(&state);
            let ffmpeg_timeout = Duration::from_secs(config.limits.ffmpeg_timeout_seconds);
            move || {
                // Blocks until disarmed (sender dropped or timeout)
                if disarm_rx.recv_timeout(ffmpeg_timeout) == Err(RecvTimeoutError::Timeout) {
                    warn!("Killing FFmpeg subprocess after {}s", ffmpeg_timeout.as_secs());

                    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.timed_out = true;
                    guard.child.kill().ok(); // Ignore errors as the process may have already exited
                }
            }
        });
        Ok(Self {
            state,
            watchdog_disarm: Some(disarm_tx),
        })
    }

    fn events(&mut self) -> ApiResult<FfmpegIterator> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .child
            .iter()
            .map_err(|err| ApiError::FfmpegError(err.into_boxed_dyn_error()))
    }

    /// Returns whether the watchdog killed the process.
    /// Only meaningful after the event iterator has been exhausted.
    fn timed_out(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).timed_out
    }
}

impl Drop for FfmpegSubprocess {
    fn drop(&mut self) {
        // Disarm the watchdog by dropping the sender. This causes recv_timeout
        // to return Err(Disconnected), letting the watchdog thread exit early.
        self.watchdog_disarm.take();

        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // Ignore errors as the process may have already exited
        guard.child.kill().ok();
        guard.child.wait().ok();
    }
}

/// Decodes a raw array of bytes into pixel data.
fn image(config: &Config, file_path: &Path, format: ImageFormat) -> ApiResult<DynamicImage> {
    let mut reader = content::map_read_result(File::open(file_path))
        .map(BufReader::new)
        .map(ImageReader::new)?;
    reader.set_format(format);
    reader.limits(image_reader_limits(config));

    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;

    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Decodes a representative frame of the image or video at the given `path`.
fn ffmpeg_frame(config: &Config, path: &Path, post_type: PostType) -> ApiResult<Option<DynamicImage>> {
    let is_video_format = matches!(post_type, PostType::Video | PostType::Flash);
    let (filter, format) = if is_video_format {
        ("thumbnail", "rgb24")
    } else {
        ("null", "rgba")
    };

    let mut process = FfmpegSubprocess::new(
        config,
        path,
        [
            "-an",
            "-sn",
            "-dn",
            "-vf",
            filter,
            "-pix_fmt",
            format,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-",
        ],
    )?;

    let mut errors = Vec::new();
    for event in process.events()? {
        match event {
            FfmpegEvent::OutputFrame(f) => {
                let buffer_len = f.data.len();
                let extracted_frame = if is_video_format {
                    RgbImage::from_raw(f.width, f.height, f.data).map(DynamicImage::ImageRgb8)
                } else {
                    RgbaImage::from_raw(f.width, f.height, f.data).map(DynamicImage::ImageRgba8)
                }
                .ok_or(ApiError::FrameBufferMismatch(f.width, f.height, buffer_len))?;
                return Ok(Some(extracted_frame));
            }
            FfmpegEvent::Log(LogLevel::Error | LogLevel::Fatal, err) | FfmpegEvent::Error(err) => errors.push(err),
            _ => {}
        }
    }
    if process.timed_out() {
        Err(ApiError::FfmpegError(FFMPEG_TIMEOUT_MESSAGE.into()))
    } else if errors.is_empty() {
        Ok(None)
    } else {
        Err(ApiError::FfmpegError(errors.join(ERROR_SEPARATOR).into()))
    }
}

/// Decodes a representative frame of the flash file at the given `path`.
fn flash_image(config: &Config, path: &Path) -> ApiResult<Option<DynamicImage>> {
    // First try feeding to FFmpeg for a representative frame
    match ffmpeg_frame(config, path, PostType::Flash) {
        Ok(Some(frame)) => return Ok(Some(frame)),
        Ok(None) => warn!("FFmpeg gave no image output for flash file, falling back to parsing flash tags..."),
        Err(err) => error!("Failed to extract thumbnail with FFmpeg: {err}"),
    }

    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let swf_buf = swf::decompress_swf(reader)?;
    let swf = swf::parse_swf(&swf_buf)?;

    // If FFmpeg fails to output an image, manually search flash tags for a decodable image
    let encoding_table = swf
        .tags
        .iter()
        .find_map(|tag| {
            if let Tag::JpegTables(table) = tag {
                Some(table)
            } else {
                None
            }
        })
        .copied();
    let image_iter = swf
        .tags
        .iter()
        .filter_map(|tag| match tag {
            Tag::DefineBits { id: _, jpeg_data } => {
                let jpeg_data = flash::glue_tables_to_jpeg(jpeg_data, encoding_table);
                Some(image::load_from_memory_with_format(&jpeg_data, ImageFormat::Jpeg).map_err(flash::Error::from))
            }
            Tag::DefineBitsLossless(bits) => flash::decode_define_bits_lossless(bits).transpose(),
            Tag::DefineBitsJpeg2 { id: _, jpeg_data } => Some(flash::decode_define_bits_jpeg(jpeg_data, None)),
            Tag::DefineBitsJpeg3(bits) => Some(flash::decode_define_bits_jpeg(bits.data, Some(bits.alpha_data))),
            _ => None,
        })
        .filter_map(|image_result| match image_result {
            Ok(image) => Some(image),
            Err(err) => {
                error!("Failure to decode flash image: {err}");
                None
            }
        });

    // Find image with largest effective width after cropping for thumbnails
    Ok(image_iter.max_by_key(|image| {
        // Convert values to `u64` to avoid overflow.
        let thumbnail_width = u64::from(config.thumbnails.post_width);
        let thumbnail_height = u64::from(config.thumbnails.post_height);
        let image_width = u64::from(image.width());
        let image_height = u64::from(image.height());

        // Condition is equivalent to image_aspect_ratio > config_thumbnail_aspect_ratio
        if image_width * thumbnail_height > thumbnail_width * image_height {
            image_height * thumbnail_width / thumbnail_height
        } else {
            image_width
        }
    }))
}

/// Returns the number of video streams in the file at `path`.
fn video_stream_count(config: &Config, path: &Path) -> ApiResult<usize> {
    let mut process = FfmpegSubprocess::new(config, path, ["-c", "copy", "-t", "0", "-f", "null", "-"])?;

    let mut stream_count = 0;
    let mut errors = Vec::new();
    for event in process.events()? {
        match event {
            FfmpegEvent::ParsedInputStream(stream) if stream.is_video() => stream_count += 1,
            FfmpegEvent::Log(LogLevel::Error | LogLevel::Fatal, err) | FfmpegEvent::Error(err) => errors.push(err),
            _ => {}
        }
    }
    if process.timed_out() {
        Err(ApiError::FfmpegError(FFMPEG_TIMEOUT_MESSAGE.into()))
    } else if stream_count > 1 || errors.is_empty() {
        Ok(stream_count)
    } else {
        Err(ApiError::FfmpegError(errors.join(ERROR_SEPARATOR).into()))
    }
}

/// Uses `FFmpeg` to determine if a file contains multiple frames
fn avif_is_animated(config: &Config, path: &Path) -> ApiResult<bool> {
    let video_stream_count = video_stream_count(config, path)?;

    let mut errors = Vec::new();
    for stream_index in 0..video_stream_count {
        let mut process = FfmpegSubprocess::new(
            config,
            path,
            [
                "-map",
                &format!("0:v:{stream_index}"),
                "-an",
                "-sn",
                "-dn",
                "-frames:v",
                "2",
                "-vf",
                "scale=1:1:flags=neighbor",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "-",
            ],
        )?;

        let mut frames = 0;
        for event in process.events()? {
            match event {
                FfmpegEvent::OutputFrame(_) => frames += 1,
                FfmpegEvent::Log(LogLevel::Error | LogLevel::Fatal, err) | FfmpegEvent::Error(err) => errors.push(err),
                _ => {}
            }
        }
        if frames > 1 {
            return Ok(true);
        } else if process.timed_out() {
            return Err(ApiError::FfmpegError(FFMPEG_TIMEOUT_MESSAGE.into()));
        }
    }
    if errors.is_empty() {
        Ok(false)
    } else {
        Err(ApiError::FfmpegError(errors.join(ERROR_SEPARATOR).into()))
    }
}

fn gif_is_animated(config: &Config, path: &Path) -> ApiResult<bool> {
    let file = content::map_read_result(File::open(path))?;
    let mut decoder = GifDecoder::new(BufReader::new(file))?;
    decoder.set_limits(image_reader_limits(config))?;

    // GIF doesn't store a frame count, so just check for a second frame.
    let mut frames = decoder.into_frames();
    frames
        .nth(1)
        .transpose()
        .map(|frame| frame.is_some())
        .map_err(ApiError::from)
}

fn webp_is_animated(config: &Config, path: &Path) -> ApiResult<bool> {
    let file = content::map_read_result(File::open(path))?;
    let mut decoder = WebPDecoder::new(BufReader::new(file))?;
    decoder.set_limits(image_reader_limits(config))?;
    Ok(decoder.has_animation())
}

/// Returns maximum decoded image size.
fn image_reader_limits(config: &Config) -> Limits {
    let max_allocation = u64::try_from(config.limits.max_image_allocation).unwrap_or(u64::MAX);

    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(max_allocation);
    limits.max_image_width = Some(config.limits.max_image_width);
    limits.max_image_height = Some(config.limits.max_image_height);
    limits
}
