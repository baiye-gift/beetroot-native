//! Selection of the default native profile. Explicit --profile callers bypass this.
use std::path::{Path,PathBuf};
pub type Result<T> = std::result::Result<T,Box<dyn std::error::Error>>;
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Location{profile:PathBuf}
pub fn pointer_file()->Result<PathBuf>{Ok(dirs_next::data_local_dir().ok_or("找不到本机数据目录")?.join("BeetrootNativeHost/profile.json"))}
fn checked(profile:&Path)->Result<PathBuf>{
    if !profile.is_absolute() || !profile.is_dir(){return Err("所选数据目录不可用，请检查磁盘和目录位置".into());}
    let profile=profile.canonicalize()?;
    if !profile.join("clipboard.db").is_file() || std::fs::read_to_string(profile.join("native-profile.txt"))? != "beetroot-native-profile-v1" {return Err("该位置不是完整的原生版数据目录".into());}
    Ok(profile)
}
pub fn read(pointer:&Path,fallback:&Path)->Result<PathBuf>{
    if !pointer.exists(){return Ok(fallback.to_owned());}
    if std::fs::metadata(pointer)?.len()>64*1024{return Err("数据目录配置过大".into());}
    let location:Location=serde_json::from_slice(&std::fs::read(pointer)?)?;
    checked(&location.profile)
}
pub fn write(pointer:&Path,profile:&Path)->Result<()>{
    let location=Location{profile:checked(profile)?};
    std::fs::create_dir_all(pointer.parent().ok_or("目录配置没有父路径")?)?;
    crate::settings::atomic_write(pointer,&serde_json::to_vec_pretty(&location)?)
}
pub fn activate(pointer:&Path,profile:&Path,launch:impl FnOnce()->std::result::Result<(),String>)->Result<()>{
    let previous=if pointer.exists(){if std::fs::metadata(pointer)?.len()>64*1024{return Err("目录配置文件过大".into());}Some(std::fs::read(pointer)?)}else{None};
    write(pointer,profile)?;
    if let Err(e)=launch(){
        let restored:Result<()>=match previous{Some(bytes)=>crate::settings::atomic_write(pointer,&bytes),None=>std::fs::remove_file(pointer).map_err(Into::into)};
        if let Err(restore)=restored{return Err(format!("重启失败：{e}；目录配置还原失败：{restore}。原数据目录仍保留").into());}
        return Err(format!("重启失败：{e}；已恢复原目录配置").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    use crate::store::Store;
    #[test]
    fn failed_restart_restores_previous_location_or_absent_pointer(){
        let d=tempfile::tempdir().unwrap();let pointer=d.path().join("location.json");let old=d.path().join("old");let new=d.path().join("new");Store::open(&old).unwrap();Store::open(&new).unwrap();
        write(&pointer,&old).unwrap();let bytes=std::fs::read(&pointer).unwrap();
        let called=std::cell::Cell::new(false);
        assert!(activate(&pointer,&new,||{called.set(true);assert_eq!(read(&pointer,d.path()).unwrap(),new.canonicalize().unwrap());Err("spawn failure".into())}).is_err());assert!(called.get());assert_eq!(std::fs::read(&pointer).unwrap(),bytes);
        std::fs::remove_file(&pointer).unwrap();assert!(activate(&pointer,&new,||Err("spawn failure".into())).is_err());assert!(!pointer.exists());
    }
    #[test]
    fn successful_activation_persists_selected_profile_before_restart(){
        let d=tempfile::tempdir().unwrap();let pointer=d.path().join("location.json");let profile=d.path().join("target");Store::open(&profile).unwrap();
        activate(&pointer,&profile,||{assert_eq!(read(&pointer,d.path()).unwrap(),profile.canonicalize().unwrap());Ok(())}).unwrap();
        assert_eq!(read(&pointer,d.path()).unwrap(),profile.canonicalize().unwrap());
    }
    #[test]
    fn missing_pointer_uses_original_location_but_valid_switch_survives_reload(){
        let d=tempfile::tempdir().unwrap();let pointer=d.path().join("host/location.json");let original=d.path().join("original");let target=d.path().join("target");
        assert_eq!(read(&pointer,&original).unwrap(),original);
        Store::open(&target).unwrap();write(&pointer,&target).unwrap();
        assert_eq!(read(&pointer,&original).unwrap(),target.canonicalize().unwrap());
        assert!(!original.exists());
    }
    #[test]
    fn unavailable_selected_location_does_not_silently_create_empty_history(){
        let d=tempfile::tempdir().unwrap();let pointer=d.path().join("location.json");let target=d.path().join("unavailable");
        std::fs::write(&pointer,serde_json::to_vec(&serde_json::json!({"profile":target})).unwrap()).unwrap();
        assert!(read(&pointer,&d.path().join("default")).is_err());assert!(!target.exists());
    }
    #[test]
    fn invalid_switch_preserves_existing_pointer_bytes(){
        let d=tempfile::tempdir().unwrap();let pointer=d.path().join("location.json");let target=d.path().join("valid");Store::open(&target).unwrap();write(&pointer,&target).unwrap();
        let previous=std::fs::read(&pointer).unwrap();assert!(write(&pointer,&d.path().join("missing")).is_err());
        assert_eq!(std::fs::read(pointer).unwrap(),previous);
    }
}
