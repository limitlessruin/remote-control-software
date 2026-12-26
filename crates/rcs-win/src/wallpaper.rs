use base64::{engine::general_purpose::STANDARD, Engine};
use image::{codecs::jpeg::JpegEncoder, ImageFormat, ImageReader};
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub fn thumbnail() -> Option<Vec<u8>> {
    let path = PathBuf::from(std::env::var_os("APPDATA")?)
        .join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
    let image = ImageReader::open(path)
        .ok()?
        .with_guessed_format().ok()?
        .decode().ok()?;
    let rgb = image.thumbnail(1280, 1280).to_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 76).encode_image(&rgb).ok()?;
    Some(jpeg)
}

fn cache_path(key: &str) -> Option<PathBuf> {
    if key.is_empty() || key.len() > 96 {
        return None;
    }
    let filename: String = key.bytes().map(|byte| format!("{byte:02x}")).collect();
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("RCS").join("wallpapers").join(format!("{filename}.jpg")))
}

pub fn store(key: &str, jpeg: &[u8]) -> anyhow::Result<()> {
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1280);
    limits.max_image_height = Some(1280);
    reader.limits(limits);
    reader.decode()?;

    let path = cache_path(key).ok_or_else(|| anyhow::anyhow!("invalid wallpaper cache path"))?;
    fs::create_dir_all(path.parent().unwrap())?;
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
    let index = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("{}-{index}.tmp", std::process::id()));
    let result = fs::write(&temp, jpeg).and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    Ok(result?)
}

pub fn load(key: &str) -> Option<String> {
    let path = cache_path(key)?;
    if fs::metadata(&path).ok()?.len() > 512 * 1024 {
        return None;
    }
    Some(STANDARD.encode(fs::read(path).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_update_preserves_last_wallpaper() {
        let key = format!("test:{}", std::process::id());
        let mut jpeg = Vec::new();
        JpegEncoder::new(&mut jpeg)
            .encode_image(&image::RgbImage::new(8, 8))
            .unwrap();
        store(&key, &jpeg).unwrap();
        assert!(store(&key, b"broken").is_err());
        assert_eq!(load(&key), Some(STANDARD.encode(jpeg)));
        fs::remove_file(cache_path(&key).unwrap()).unwrap();
    }
}
