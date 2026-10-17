use std::path::{Path, PathBuf};
pub fn validate_image(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.starts_with(root) || !path.is_file() {
        return Err("OCR 仅处理历史目录内的图片".into());
    }
    if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 16 * 1024 * 1024 {
        return Err("图片超过 16 MiB".into());
    }
    let (w, h) = image::ImageReader::open(&path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 16_777_216 {
        return Err("图片像素过大".into());
    }
    Ok(path)
}

/// Called on an isolated worker; never loads an OCR model until requested.
pub fn recognize_text(root: &Path, path: &Path) -> Result<String, String> {
    use windows::{
        core::HSTRING,
        Graphics::Imaging::{BitmapDecoder, BitmapPixelFormat, SoftwareBitmap},
        Media::Ocr::OcrEngine,
        Storage::StorageFile,
        Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    };
    let path = validate_image(root, path)?;
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED).map_err(|e| e.to_string())?;
    }
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                RoUninitialize();
            }
        }
    }
    let _apartment = Apartment;
    let path = path
        .to_string_lossy()
        .strip_prefix("\\\\?\\")
        .unwrap_or(&path.to_string_lossy())
        .to_owned();
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))
        .and_then(|op| op.get())
        .map_err(|e| format!("无法读取 OCR 图片：{e}"))?;
    let stream = file
        .OpenReadAsync()
        .and_then(|op| op.get())
        .map_err(|e| e.to_string())?;
    let decoder = BitmapDecoder::CreateAsync(&stream)
        .and_then(|op| op.get())
        .map_err(|e| e.to_string())?;
    let raw = decoder
        .GetSoftwareBitmapAsync()
        .and_then(|op| op.get())
        .map_err(|e| e.to_string())?;
    if raw.PixelWidth().map_err(|e| e.to_string())?
        > OcrEngine::MaxImageDimension().map_err(|e| e.to_string())? as i32
        || raw.PixelHeight().map_err(|e| e.to_string())?
            > OcrEngine::MaxImageDimension().map_err(|e| e.to_string())? as i32
    {
        return Err("图片边长超出 Windows OCR 限制，请缩小图片".into());
    }
    let bitmap =
        SoftwareBitmap::Convert(&raw, BitmapPixelFormat::Bgra8).map_err(|e| e.to_string())?;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|_| "Windows OCR 没有可用的语言包，请在系统语言设置中添加".to_string())?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .and_then(|op| op.get())
        .map_err(|e| format!("OCR 识别失败，请检查系统语言包：{e}"))?;
    let text = result.Text().map_err(|e| e.to_string())?.to_string();
    if text.trim().is_empty() {
        return Err("没有识别到文字".into());
    }
    Ok(text)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_owned_bounded_png_is_accepted_for_ocr() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("images");
        std::fs::create_dir(&root).unwrap();
        let good = root.join("ok.png");
        image::RgbaImage::new(10, 10).save(&good).unwrap();
        assert_eq!(
            validate_image(&root, &good).unwrap(),
            good.canonicalize().unwrap()
        );
        let foreign = d.path().join("outside.png");
        image::RgbaImage::new(2, 2).save(&foreign).unwrap();
        assert!(validate_image(&root, &foreign).is_err());
        let bad = root.join("bad.png");
        std::fs::write(&bad, "not an image").unwrap();
        assert!(validate_image(&root, &bad).is_err());
    }
}

