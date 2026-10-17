//! Local, content-free migration/verification utility. Never accesses the clipboard.
use beetroot_native::{commands::{Capture,ClipboardContent},settings::Settings,store::Store};
use rusqlite::{Connection,OpenFlags};
use sha2::{Digest,Sha256};
use std::path::{Path,PathBuf};
fn fingerprint(path:&Path)->Result<String,Box<dyn std::error::Error>> { Ok(format!("{:X}",Sha256::digest(std::fs::read(path)?))) }
fn main()->Result<(),Box<dyn std::error::Error>> {
    let args=std::env::args().collect::<Vec<_>>();
    let arg=|key:&str|args.windows(2).find(|p|p[0]==key).map(|p|PathBuf::from(&p[1]));
    let root=arg("--profile").ok_or("--profile required")?;
    let mut db=Store::open(&root)?;
    let mut result=serde_json::json!({"profile":root});
    if let Some(source)=arg("--import-legacy") {
        let before=fingerprint(&source)?;
        let old=Connection::open_with_flags(&source,OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let count:i64=old.query_row("SELECT count(*) FROM clipboard_items",[],|r|r.get(0))?;
        let n=db.import_legacy(&source)?;
        let after=fingerprint(&source)?;
        if before!=after {return Err("Legacy database bytes changed".into());}
        result["legacy_rows"]=count.into();result["imported"]=n.into();result["legacy_sha256"]=before.into();result["legacy_unchanged"]=true.into();
    }
    if args.iter().any(|a|a=="--seed-synthetic-500") {
        for index in 0..500 {
            db.insert(&Capture{content:ClipboardContent::Text{text:format!("原生剪贴板验证记录 {index:04} · Native clipboard test\nhttps://example.invalid/item/{index}"),html:None},source_app:Some("SyntheticFixture.exe".into()),source_title:None})?;
        }
        Settings::default().save(&root)?;
    }
    let rows=db.all()?;
    let images=rows.iter().filter(|i|i.content_type=="image").count();
    let missing=rows.iter().filter_map(|i|i.image_path.as_deref()).filter(|p|!Path::new(p).is_file()).count();
    result["rows"]=rows.len().into();result["images"]=images.into();result["missing_images"]=missing.into();
    result["favorites"]=rows.iter().filter(|i|i.starred).count().into();result["notes"]=rows.iter().filter(|i|i.note.is_some()).count().into();
    println!("{}",serde_json::to_string_pretty(&result)?);
    if missing>0{return Err("Profile has missing images".into());} Ok(())
}
