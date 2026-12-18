#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use std::{path::PathBuf, process::Command, sync::{Arc,atomic::{AtomicBool,Ordering}}};
use std::os::windows::process::CommandExt;
use tauri::{Emitter,Manager};
use serde_json::{Value,json};

use base64::{Engine,engine::general_purpose::STANDARD};
mod app_update;
mod browser_preview;
mod engine;
mod runtime_host;
use app_update::AppUpdater;

#[repr(C)] struct Blob { len:u32, data:*mut u8 }
#[link(name="Crypt32")] extern "system" {
 fn CryptProtectData(input:*const Blob, description:*const u16, entropy:*const Blob,reserved:*mut std::ffi::c_void,prompt:*mut std::ffi::c_void,flags:u32,output:*mut Blob)->i32;
 fn CryptUnprotectData(input:*const Blob, description:*mut *mut u16,entropy:*const Blob,reserved:*mut std::ffi::c_void,prompt:*mut std::ffi::c_void,flags:u32,output:*mut Blob)->i32;
}
#[link(name="Kernel32")] extern "system" {
 fn LocalFree(memory:*mut std::ffi::c_void)->*mut std::ffi::c_void;
 fn GetUserDefaultUILanguage()->u16;
}
fn crypt(method:&str,value:&str)->Result<String,String>{
 let mut bytes=if method=="protect"{value.as_bytes().to_vec()}else{STANDARD.decode(value).map_err(|e|e.to_string())?};
 let input=Blob{len:bytes.len() as u32,data:bytes.as_mut_ptr()};let mut out=Blob{len:0,data:std::ptr::null_mut()};
 unsafe {let ok=if method=="protect" {CryptProtectData(&input,std::ptr::null(),std::ptr::null(),std::ptr::null_mut(),std::ptr::null_mut(),1,&mut out)}else{CryptUnprotectData(&input,std::ptr::null_mut(),std::ptr::null(),std::ptr::null_mut(),std::ptr::null_mut(),1,&mut out)};
 if ok==0{return Err(format!("Windows 凭据保护失败：{}",std::io::Error::last_os_error()));}
 let result=std::slice::from_raw_parts(out.data,out.len as usize).to_vec();LocalFree(out.data.cast());
 if method=="protect"{Ok(STANDARD.encode(result))}else{String::from_utf8(result).map_err(|e|e.to_string())}}
}
struct Backend {
    root: PathBuf,
    engine: Arc<engine::Engine>,
    closing: AtomicBool,
}
impl Backend {
    fn start(app: &tauri::AppHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let exe = std::env::current_exe()?;
        let bundled = exe.parent().ok_or("应用路径无效")?.join("runtimes");
        let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.runtime");
        let runtime = std::env::var_os("ENTROTECT_RUNTIME_DIR").map(PathBuf::from)
            .unwrap_or_else(|| if bundled.is_dir() { bundled } else { checkout });
        let root = std::env::var_os("ENTROTECT_DATA_DIR").map(PathBuf::from)
            .or_else(||std::env::var_os("APPDATA").map(|base|PathBuf::from(base).join("EntroTectNative")))
            .ok_or("无法读取应用数据目录")?;
        std::fs::create_dir_all(&root)?;
        let handle = app.clone();
        let engine = engine::Engine::open(root.clone(), runtime, Arc::new(move|event| {
            let _ = handle.emit("entrotect:event", event);
        }))?;
        let start = engine.clone();
        tauri::async_runtime::spawn(async move { start.start(); });
        Ok(Self { root, engine, closing: AtomicBool::new(false) })
    }
    async fn call(&self, method: &str, params: Value) -> Result<Value,String> {
        self.engine.call(method, params).await.map_err(|error|error.to_string())
    }
    fn stop_child(&self) { self.engine.force_close(); }
}
fn request_shutdown(app:&tauri::AppHandle){
 if app.state::<Backend>().closing.swap(true,Ordering::AcqRel){return;}
 if let Some(window)=app.get_webview_window("main"){let _=window.hide();}
 let app=app.clone();
 tauri::async_runtime::spawn(async move{
  let backend=app.state::<Backend>();
  let workbench=app.state::<WorkbenchWriter>();
  let _saved=workbench.0.lock().await;
  let updater=app.state::<AppUpdater>();
  let ready=if let Some(update)=updater.ready(false){
   updater.read_installer(&app,&update).await.ok().map(|bytes|(update,bytes))
  }else{None};
  if backend.call("shutdown",json!({})).await.is_ok(){
   if let Some((update,bytes))=ready{
    backend.stop_child();
    updater.launch(&app,update,bytes,false).await;
   }
  }
  app.exit(0);
 });
}
async fn install_app_update(app:&tauri::AppHandle,state:&Backend)->Result<Value,String>{
 if state.closing.swap(true,Ordering::AcqRel){return Err("应用正在退出".into());}
 let updater=app.state::<AppUpdater>();
 let prepared=async{
  let update=updater.ready(true).ok_or("当前没有已验证的更新包")?;
  let bytes=updater.read_installer(app,&update).await?;
  state.call("app:shutdownForUpdate",json!({})).await?;
  Ok::<_,String>((update,bytes))
 }.await;
 match prepared{
  Ok((update,bytes))=>{
   state.stop_child();
   updater.launch(app,update,bytes,true).await;
   Ok(Value::Null)
  },
  Err(error)=>{state.closing.store(false,Ordering::Release);Err(error)}
 }
}
#[tauri::command]
async fn desktop_call(app:tauri::AppHandle,state:tauri::State<'_,Backend>,method:String,params:Option<Value>,locale:Option<String>)->Result<Value,String>{
 let p=params.unwrap_or_else(||json!({}));
 let english=locale.as_deref()==Some("en");
 match method.as_str(){
  "language:system"=>{let chinese=(unsafe { GetUserDefaultUILanguage() } & 0x03ff)==0x04;Ok(json!(if chinese{"zh-CN"}else{"en"}))},
  "window:close"=>{request_shutdown(&app);Ok(Value::Null)},
  "window:minimize"|"window:toggleMaximize"|"window:isMaximized"|"window:startDragging"=>{
   let window=app.get_webview_window("main").ok_or("找不到主窗口")?;
   match method.as_str(){
    "window:minimize"=>window.minimize(),
    "window:startDragging"=>window.start_dragging(),
    "window:toggleMaximize"=>if window.is_maximized().map_err(|e|e.to_string())?{window.unmaximize()}else{window.maximize()},
    _=>Ok(()),
   }.map_err(|e|e.to_string())?;
   Ok(json!(window.is_maximized().map_err(|e|e.to_string())?))
  },
  "app:updateStatus"=>Ok(app.state::<AppUpdater>().status()),
  _ if state.closing.load(Ordering::Acquire)=>Err("应用正在退出".into()),
  "bootstrap"=>{
   let mut result=state.call(&method,p).await?;
   let path=state.root.join("workbench.json");
   let board=tauri::async_runtime::spawn_blocking(move||entrotect_core::native::read_json::<entrotect_core::Workbench>(&path)).await.map_err(|e|e.to_string())?.map_err(|e|e.to_string())?;
   result["workbench"]=json!(board);
   Ok(result)
  },
  "workbench:save"=>{
   let writer=app.state::<WorkbenchWriter>();
   let mut previous=writer.0.lock().await;
   let order=p["order"].as_u64();
   let page=p["page"].as_str().unwrap_or("");
   if let (Some(order),Some((saved_page,saved_order)))=(order,previous.as_ref()) {
    if saved_page==page && *saved_order>=order{return Ok(Value::Null);}
   }
   let path=state.root.join("workbench.json");
   let board:entrotect_core::Workbench=serde_json::from_value(p["value"].clone()).map_err(|e|e.to_string())?;
   tauri::async_runtime::spawn_blocking(move||entrotect_core::native::write_json(&path,&board)).await.map_err(|e|e.to_string())?.map_err(|e|e.to_string())?;
   *previous=order.map(|n|(page.to_owned(),n));
   Ok(Value::Null)
  },
  "workspace:editor"=>{
   let workspace=PathBuf::from(p["workspace"].as_str().ok_or("无效的项目路径")?);
   let path=p["path"].as_str().ok_or("无效的文件引用")?.to_owned();
   tauri::async_runtime::spawn_blocking(move||{
    let file=entrotect_core::native::preview_reference(&workspace,&path).map_err(|e|e.to_string())?;
    if file.binary {return Err("请选择文本文件".to_owned());}
    let editor=[("LOCALAPPDATA",r"Programs\Microsoft VS Code\Code.exe"),("ProgramFiles",r"Microsoft VS Code\Code.exe"),("SystemRoot",r"System32\notepad.exe")]
      .into_iter().filter_map(|(key,name)|std::env::var_os(key).map(|dir|PathBuf::from(dir).join(name)))
      .find(|path|path.is_absolute()&&path.is_file()).ok_or("找不到可用的编辑器")?;
    Command::new(editor).arg(workspace.join(file.path)).spawn().map_err(|e|e.to_string())?;
    Ok(Value::Null)
   }).await.map_err(|e|e.to_string())?
  },
  "workspace:read-reference"=>{
   let workspace=PathBuf::from(p["workspace"].as_str().ok_or("无效的项目路径")?);
   let path=p["reference"]["path"].as_str().ok_or("无效的文件引用")?.to_owned();
   tauri::async_runtime::spawn_blocking(move||entrotect_core::native::preview_reference(&workspace,&path)).await.map_err(|e|e.to_string())?.map(|v|json!(v)).map_err(|e|e.to_string())
  },
  "workspace:files"|"workspace:read"=>{
   let workspace=PathBuf::from(p["workspace"].as_str().ok_or("无效的项目路径")?);
   let relative=p["path"].as_str().unwrap_or("").to_owned();
   tauri::async_runtime::spawn_blocking(move||if method=="workspace:files"{
    entrotect_core::native::files(&workspace,&relative).map(|list|json!(list))
   }else{entrotect_core::native::preview(&workspace,&relative).map(|file|json!(file))}).await.map_err(|e|e.to_string())?.map_err(|e|e.to_string())
  },
  "dialog:zip"=>{let file=tauri::async_runtime::spawn_blocking(||rfd::FileDialog::new().add_filter("ZIP",&["zip"]).pick_file()).await.map_err(|e|e.to_string())?;Ok(json!(file))},
  "app:checkUpdate"=>Ok(app.state::<AppUpdater>().check(&app,true).await),
  "app:installUpdate"=>install_app_update(&app,&state).await,
  "settings:save"=>{
   let saved=state.call(&method,p).await?;
   app.state::<AppUpdater>().set_automatic(&app,saved["autoAppUpdate"].as_bool()!=Some(false));
   Ok(saved)
  },
  "dialog:directory"|"dialog:executable"=>{let directory=method=="dialog:directory";let file=tauri::async_runtime::spawn_blocking(move||if directory{rfd::FileDialog::new().pick_folder()}else{rfd::FileDialog::new().add_filter(if english{"Executable"}else{"程序"},&["exe","js","mjs","cjs"]).pick_file()}).await.map_err(|e|e.to_string())?;Ok(file.map(|v|json!(v)).unwrap_or(Value::Null))},
  "path:open"=>{let path=PathBuf::from(p["path"].as_str().ok_or("无效路径")?);if !path.is_absolute(){return Err("只能打开本地绝对路径".into());}Command::new("explorer.exe").arg(path).creation_flags(0x08000000).spawn().map_err(|e|e.to_string())?;Ok(Value::Null)},
  "browser:preview"=>browser_preview::dispatch(app,state.root.join("web-preview"),p).await,
  "link:open"=>{
   let url=browser_preview::web_url(p["url"].as_str().ok_or("无效链接")?)?;
   Command::new("explorer.exe").arg(url.as_str()).creation_flags(0x08000000).spawn().map_err(|e|e.to_string())?;
   Ok(Value::Null)
  },
  "agent:login" => {
   let env_key = match p["harness"].as_str() {
    Some("kimi") => "KIMI_CODE_HOME",
    Some("codex") => "CODEX_HOME",
    _ => return Err("当前 Harness 不使用独立登录".into()),
   };
   let command = state.call("agent:login", p).await?;
   let executable = PathBuf::from(command["executable"].as_str().ok_or("无效的登录程序")?);
   let home = PathBuf::from(command["home"].as_str().ok_or("无效的登录目录")?);
   let args = command["args"].as_array().ok_or("无效的登录参数")?.iter()
    .map(|value| value.as_str().ok_or("无效的登录参数")).collect::<Result<Vec<_>, _>>()?;
   if !executable.is_absolute() || !home.is_absolute() {
    return Err("登录程序和目录必须是绝对路径".into());
   }
   let mut child = Command::new(executable);
   child.args(args).current_dir(&home).env(env_key, &home).env_remove("ELECTRON_RUN_AS_NODE");
   if env_key == "CODEX_HOME" { child.env("CODEX_SQLITE_HOME", &home); }
   child.creation_flags(0x00000010).spawn().map_err(|error| error.to_string())?;
   Ok(Value::Null)
  },
  _=>state.call(&method,p).await
 }
}
struct WorkbenchWriter(tokio::sync::Mutex<Option<(String,u64)>>);
fn main(){
 if std::env::args().nth(1).as_deref()==Some("--extension-mcp"){
  let ticket=std::env::args().nth(2).unwrap_or_default();
  if engine::extension_worker(&ticket).is_err(){std::process::exit(1)}
  return
 }
 let mut context=tauri::generate_context!();
 // Independent data profiles need independent instance locks and WebView stores.
 // The default profile keeps the original application identifier.
 if let Some(root)=std::env::var_os("ENTROTECT_DATA_DIR") {
  use std::hash::{Hash,Hasher};
  let root=PathBuf::from(root);let root=if root.is_absolute(){root}else{std::env::current_dir().unwrap().join(root)};
  let _=std::fs::create_dir_all(&root);let root=std::fs::canonicalize(&root).unwrap_or(root);
  let mut hash=std::collections::hash_map::DefaultHasher::new();root.to_string_lossy().to_lowercase().hash(&mut hash);
  context.config_mut().identifier=format!("app.entrotect.desktop.profile-{:x}",hash.finish());
 }
 let builder=tauri::Builder::default().plugin(tauri_plugin_single_instance::init(|app,_,_|{if let Some(w)=app.get_webview_window("main"){let _=w.unminimize();let _=w.set_focus();}}));
 let builder=if context.config().plugins.0.contains_key("updater"){
  builder.plugin(tauri_plugin_updater::Builder::new().build())
 }else{builder};
 builder.manage(WorkbenchWriter(tokio::sync::Mutex::new(None))).setup(|app|{let backend=Backend::start(app.handle())?;let updater=AppUpdater::new(app.handle(),&backend.root);app.manage(backend);app.manage(updater);AppUpdater::start(app.handle().clone());Ok(())})
 .on_page_load(|webview,payload|{if webview.label()=="main"&&matches!(payload.event(),tauri::webview::PageLoadEvent::Started){browser_preview::close_all();}})
 .on_window_event(|window,event|{if let tauri::WindowEvent::CloseRequested{api,..}=event{api.prevent_close();request_shutdown(window.app_handle());}})
 .invoke_handler(tauri::generate_handler![desktop_call])
 .build(context).expect("Tauri 启动失败")
 .run(|app,event|{if let tauri::RunEvent::Exit=event{if let Some(state)=app.try_state::<Backend>(){state.stop_child();}}});
}

#[cfg(test)] mod tests{#[test] fn windows_credentials_round_trip(){let encrypted=super::crypt("protect","test-not-a-real-key").unwrap();assert_ne!(encrypted,"test-not-a-real-key");assert_eq!(super::crypt("unprotect",&encrypted).unwrap(),"test-not-a-real-key");}}
