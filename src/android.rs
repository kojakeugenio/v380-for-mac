//! The calls the Android app and its widget make.
use crate::app::App;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jboolean, jstring};
use jni::JNIEnv;
use std::sync::{Arc, OnceLock};

/// Before anything else: where to keep the pairing, and the app's context, which finding the network's name servers needs.
#[no_mangle]
pub extern "system" fn Java_com_v380viewer_app_Engine_prepare(
    mut env: JNIEnv,
    engine: JClass,
    context: JObject,
    folder: JString,
) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let folder: String = env.get_string(&folder).map(Into::into).unwrap_or_default();
    ONCE.call_once(|| {
        if let (Ok(vm), Ok(engine)) = (env.get_java_vm(), env.new_global_ref(&engine)) {
            let _ = JAVA.set((vm, engine));
        }
        if let (Ok(vm), Ok(context)) = (env.get_java_vm(), env.new_global_ref(&context)) {
            // Both must stay valid for as long as the process runs, so the reference is never dropped.
            unsafe {
                iroh::dns::install_android_jni_context(
                    vm.get_java_vm_pointer().cast(),
                    context.as_obj().as_raw().cast(),
                )
            }
            std::mem::forget(context);
        }
        crate::link::open(folder.as_ref());
    });
}

/// The app's own class, kept because the engine's threads cannot look it up.
static JAVA: OnceLock<(jni::JavaVM, jni::objects::GlobalRef)> = OnceLock::new();
pub mod vault {
    use jni::objects::{JByteArray, JClass};
    fn run(what: &str, data: &[u8]) -> Option<Vec<u8>> {
        let (vm, engine) = super::JAVA.get()?;
        let mut env = vm.attach_current_thread().ok()?;
        let class: &JClass = engine.as_obj().into();
        let given = env.byte_array_from_slice(data).ok()?;
        match env
            .call_static_method(class, what, "([B)[B", &[(&given).into()])
            .and_then(|v| v.l())
        {
            Ok(made) if !made.is_null() => env.convert_byte_array(JByteArray::from(made)).ok(),
            _ => {
                let _ = env.exception_clear();
                None
            }
        }
    }
    pub fn seal(data: &[u8]) -> Option<Vec<u8>> {
        run("seal", data)
    }
    pub fn open(data: &[u8]) -> Option<Vec<u8>> {
        run("open", data)
    }
}

static APP: OnceLock<Option<(Arc<App>, String)>> = OnceLock::new();

#[no_mangle]
pub extern "system" fn Java_com_v380viewer_app_Engine_start(
    mut env: JNIEnv,
    _: JClass,
    folder: JString,
) -> jstring {
    let folder: String = env.get_string(&folder).map(Into::into).unwrap_or_default();
    match APP.get_or_init(|| App::start(folder.as_ref()).ok()) {
        Some((_, address)) => env
            .new_string(address)
            .map_or(std::ptr::null_mut(), |s| s.into_raw()),
        None => std::ptr::null_mut(),
    }
}
#[no_mangle]
pub extern "system" fn Java_com_v380viewer_app_Engine_active(_: JNIEnv, _: JClass, on: jboolean) {
    if let Some(Some((app, _))) = APP.get() {
        app.set_active(on != 0)
    }
}
/// Save one camera picture as `still.mp4` in `out`. Returns null, or what went wrong.
#[no_mangle]
pub extern "system" fn Java_com_v380viewer_app_Engine_still(
    mut env: JNIEnv,
    _: JClass,
    folder: JString,
    out: JString,
) -> jstring {
    let mut text =
        |s: &JString| -> String { env.get_string(s).map(Into::into).unwrap_or_default() };
    let (folder, out) = (text(&folder), text(&out));
    let result = crate::app::still(folder.as_ref(), out.as_ref());
    // The widget works while the app is closed: don't stay connected for it.
    if !matches!(APP.get(), Some(Some((app, _))) if app.is_active()) {
        crate::link::open(folder.as_ref()).rest()
    }
    match result {
        Ok(_) => std::ptr::null_mut(),
        Err(e) => env
            .new_string(e.text)
            .map_or(std::ptr::null_mut(), |s| s.into_raw()),
    }
}
