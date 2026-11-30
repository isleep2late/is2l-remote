use base::message_proto::CameraFrame;
use hbb_common::{bail, config::Config, libc, log, ResultType};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const OPTION: &str = "allow-phone-camera";
pub const OPTION_DEVICE: &str = "phone-camera-device";
const SYS_DIR: &str = "/sys/devices/virtual/video4linux";
const MAX_FRAME: usize = 4 * 1024 * 1024;
const VIDIOC_S_FMT: libc::c_ulong = 0xC0D0_5605;
const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const PIX_FMT_MJPEG: u32 = u32::from_le_bytes(*b"MJPG");
const FIELD_NONE: u32 = 1;
const COLORSPACE_JPEG: u32 = 7;

#[repr(C)]
struct PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    private: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
struct Format {
    kind: u32,
    pad: u32,
    pix: PixFormat,
    rest: [u8; 152],
}

struct Writer {
    conn_id: i32,
    file: File,
    width: u32,
    height: u32,
}

lazy_static::lazy_static! {
    static ref WRITER: Mutex<Option<Writer>> = Mutex::new(None);
}

pub fn enabled() -> bool {
    Config::get_option(OPTION) != "N"
}

fn valid(frame: &CameraFrame) -> bool {
    frame.jpeg.len() >= 4
        && frame.jpeg.len() <= MAX_FRAME
        && frame.jpeg.starts_with(&[0xFF, 0xD8])
        && (16..=4096).contains(&frame.width)
        && (16..=4096).contains(&frame.height)
}

fn pick_device(entries: &[(String, String)]) -> Option<String> {
    entries
        .iter()
        .find(|(_, label)| label.to_lowercase().contains("is2l"))
        .or_else(|| entries.first())
        .map(|(node, _)| node.clone())
}

fn find_device() -> Option<PathBuf> {
    let chosen = Config::get_option(OPTION_DEVICE);
    if !chosen.is_empty() {
        return Some(PathBuf::from(chosen));
    }
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(SYS_DIR).ok()?.flatten() {
        let node = entry.file_name().to_string_lossy().into_owned();
        if !node.starts_with("video") {
            continue;
        }
        let label = std::fs::read_to_string(entry.path().join("name")).unwrap_or_default();
        entries.push((node, label.trim().to_owned()));
    }
    entries.sort();
    pick_device(&entries).map(|node| Path::new("/dev").join(node))
}

fn open(conn_id: i32, width: u32, height: u32) -> ResultType<Writer> {
    let Some(path) = find_device() else {
        bail!("no v4l2loopback device, load the v4l2loopback module first");
    };
    let file = OpenOptions::new().read(true).write(true).open(&path)?;
    let mut format = Format {
        kind: BUF_TYPE_VIDEO_OUTPUT,
        pad: 0,
        pix: PixFormat {
            width,
            height,
            pixelformat: PIX_FMT_MJPEG,
            field: FIELD_NONE,
            bytesperline: 0,
            sizeimage: width * height * 2,
            colorspace: COLORSPACE_JPEG,
            private: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        },
        rest: [0; 152],
    };
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_FMT, &mut format as *mut Format) };
    if rc != 0 {
        bail!(
            "{} refused the camera format: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
    log::info!("phone camera: {}x{} into {}", width, height, path.display());
    Ok(Writer {
        conn_id,
        file,
        width,
        height,
    })
}

pub fn handle_frame(conn_id: i32, frame: &CameraFrame) {
    let mut writer = WRITER.lock().unwrap();
    if frame.end {
        if writer.as_ref().map(|w| w.conn_id) == Some(conn_id) {
            *writer = None;
        }
        return;
    }
    if !valid(frame) {
        return;
    }
    let reopen = match writer.as_ref() {
        Some(w) if w.conn_id != conn_id => return,
        Some(w) => w.width != frame.width || w.height != frame.height,
        None => true,
    };
    if reopen {
        *writer = None;
        match open(conn_id, frame.width, frame.height) {
            Ok(w) => *writer = Some(w),
            Err(e) => {
                hbb_common::throttled_log!(
                    std::time::Duration::from_secs(30),
                    warn,
                    "phone camera: {}",
                    e
                );
                return;
            }
        }
    }
    if let Some(w) = writer.as_mut() {
        if let Err(e) = w.file.write_all(&frame.jpeg) {
            log::warn!("phone camera: write failed: {}", e);
            *writer = None;
        }
    }
}

pub fn on_connection_closed(conn_id: i32) {
    let mut writer = WRITER.lock().unwrap();
    if writer.as_ref().map(|w| w.conn_id) == Some(conn_id) {
        *writer = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(jpeg: &[u8], width: u32, height: u32) -> CameraFrame {
        CameraFrame {
            jpeg: jpeg.to_vec().into(),
            width,
            height,
            ..Default::default()
        }
    }

    #[test]
    fn the_format_struct_has_the_kernel_layout() {
        assert_eq!(std::mem::size_of::<Format>(), 208);
        assert_eq!(std::mem::size_of::<PixFormat>(), 48);
        assert_eq!(PIX_FMT_MJPEG, 0x4750_4A4D);
    }

    #[test]
    fn accepts_only_jpeg_frames_of_a_sane_size() {
        assert!(valid(&frame(&[0xFF, 0xD8, 0xFF, 0xD9], 1280, 720)));
        assert!(!valid(&frame(&[0x00, 0xD8, 0xFF, 0xD9], 1280, 720)));
        assert!(!valid(&frame(&[0xFF, 0xD8, 0xFF, 0xD9], 0, 720)));
        assert!(!valid(&frame(&[0xFF, 0xD8, 0xFF, 0xD9], 1280, 9000)));
        assert!(!valid(&frame(&vec![0xFF; MAX_FRAME + 1], 1280, 720)));
    }

    #[test]
    fn prefers_the_device_labelled_for_is2l() {
        let entries = vec![
            ("video4".to_owned(), "OBS Virtual Camera".to_owned()),
            ("video5".to_owned(), "is2l Phone Camera".to_owned()),
        ];
        assert_eq!(pick_device(&entries).as_deref(), Some("video5"));
        assert_eq!(pick_device(&entries[..1]).as_deref(), Some("video4"));
        assert_eq!(pick_device(&[]), None);
    }
}
