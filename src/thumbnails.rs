//! Bounded, read-only image thumbnails. Decoding is run on one dedicated worker.
use std::path::Path;
pub struct Thumbnail { pub width:u32,pub height:u32,pub rgba:Vec<u8> }
pub fn decode_owned(root:&Path,path:&Path)->Result<Thumbnail,String>{
    use image::ImageDecoder;
    let root=root.canonicalize().map_err(|e|e.to_string())?;
    let path=path.canonicalize().map_err(|e|e.to_string())?;
    if !path.starts_with(&root) || !path.is_file(){return Err("Thumbnail must be an owned history image".into());}
    if std::fs::metadata(&path).map_err(|e|e.to_string())?.len()>16*1024*1024{return Err("Thumbnail source exceeds 16 MiB".into());}
    let mut reader=image::ImageReader::open(&path).map_err(|e|e.to_string())?;
    reader.set_format(image::ImageFormat::Png);
    let mut limits=image::Limits::default();limits.max_alloc=Some(64*1024*1024);reader.limits(limits);
    let decoder=reader.into_decoder().map_err(|e|e.to_string())?;
    let (w,h)=decoder.dimensions();
    if w==0 || h==0 || u64::from(w)*u64::from(h)>16_777_216 || decoder.total_bytes()>64*1024*1024{return Err("Thumbnail source exceeds decoded image limits".into());}
    let image=image::DynamicImage::from_decoder(decoder).map_err(|e|e.to_string())?;
    let pixels=image.thumbnail(128,80).to_rgba8();
    Ok(Thumbnail{width:pixels.width(),height:pixels.height(),rgba:pixels.into_raw()})
}
pub struct CacheOrder{ids:std::collections::VecDeque<i64>,capacity:usize}
impl CacheOrder{
    pub fn new(capacity:usize)->Self{Self{ids:std::collections::VecDeque::new(),capacity:capacity.max(1)}}
    pub fn touch(&mut self,id:i64)->Option<i64>{self.ids.retain(|entry|*entry!=id);self.ids.push_back(id);if self.ids.len()>self.capacity{self.ids.pop_front()}else{None}}
    pub fn clear(&mut self){self.ids.clear();}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_evicts_oldest_but_retains_recently_visible_rows(){
        let mut cache=CacheOrder::new(2);
        assert_eq!(cache.touch(1),None);assert_eq!(cache.touch(2),None);assert_eq!(cache.touch(1),None);assert_eq!(cache.touch(3),Some(2));
        for id in 4..100 {cache.touch(id);assert!(cache.ids.len()<=2);}
        cache.clear();assert!(cache.ids.is_empty());
    }
    #[test]
    fn thumbnail_is_small_keeps_aspect_and_never_changes_source(){
        let d=tempfile::tempdir().unwrap();let root=d.path().join("images");std::fs::create_dir(&root).unwrap();let path=root.join("wide.png");
        image::RgbaImage::from_pixel(1280,720,image::Rgba([10,30,50,255])).save(&path).unwrap();
        let original=std::fs::read(&path).unwrap();let thumb=decode_owned(&root,&path).unwrap();
        assert_eq!((thumb.width,thumb.height),(128,72));assert_eq!(thumb.rgba.len(),128*72*4);assert_eq!(std::fs::read(path).unwrap(),original);
    }
    #[test]
    fn thumbnail_rejects_foreign_files_and_invalid_owned_files(){
        let d=tempfile::tempdir().unwrap();let root=d.path().join("images");std::fs::create_dir(&root).unwrap();let foreign=d.path().join("foreign.png");
        image::RgbaImage::new(2,2).save(&foreign).unwrap();assert!(decode_owned(&root,&foreign).is_err());
        let invalid=root.join("bad.png");std::fs::write(&invalid,b"invalid PNG").unwrap();assert!(decode_owned(&root,&invalid).is_err());
    }
}
