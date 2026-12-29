//! The border to Kotlin. `Border.kt` is the other half of it.
//!
//! Kotlin calls three functions, and this calls one. What goes over the border is JSON, see
//! [`crate::message`], and once the key of this phone. Nobody waits here: an order only gets into a
//! queue, and Kotlin does the same with what it's told.

#![allow(unsafe_code)]

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    io::{self, Write},
    panic,
    sync::{Mutex, Once, PoisonError},
};

use jni::{
    Env, JavaVM, NativeMethod,
    errors::Error,
    jni_sig, jni_str, native_method,
    objects::{JByteArray, JClass, JObject, JString, JValue},
    strings::JNIStr,
    sys::{self, JNI_ERR, JNI_VERSION_1_6, jint},
};
use sepulkit_link::remote::key::DeviceKey;
use tracing::{Level, Metadata};
use tracing_subscriber::fmt::MakeWriter;

use crate::{
    message::Show,
    phone::{Phone, Start},
};

/// Kotlin's half of the border. Nothing else in Rust knows the name of the package.
const BORDER: &JNIStr = jni_str!("io/github/rumukh/sepulkit/Border");

/// What the app is called in Android's log.
const TAG: &CStr = c"phone";

const METHODS: &[NativeMethod] = &[
    native_method! { static fn new_key() -> [jbyte] },
    native_method! {
        static fn start(settings: [jbyte], key: [jbyte], listener: JObject) -> JString
    },
    native_method! { static fn order(json: [jbyte]) },
];

/// It lives as long as the process does.
static PHONE: Mutex<Option<Phone>> = Mutex::new(None);

/// Android calls this when it has loaded the library.
///
/// # Safety
///
/// `vm` has to be the machine that this process runs in.
#[unsafe(no_mangle)]
unsafe extern "system" fn JNI_OnLoad(vm: *mut sys::JavaVM, _: *mut c_void) -> jint {
    start_log();
    // SAFETY: Android gives us the one that's there.
    let vm = unsafe { JavaVM::from_raw(vm) };
    let registered = vm.attach_current_thread(|env| {
        let border = env.find_class(BORDER)?;
        // SAFETY: `native_method!` has checked that each function has the signature that it says, and
        // all of them are static, there as well as here.
        unsafe { env.register_native_methods(border, METHODS) }
    });
    match registered {
        Ok(()) => JNI_VERSION_1_6,
        Err(error) => {
            tracing::error!("Kotlin's half of the border doesn't fit: {error}");
            JNI_ERR
        }
    }
}

/// A private key for this phone. It isn't saved here.
fn new_key<'local>(
    env: &mut Env<'local>,
    _: JClass<'local>,
) -> Result<JByteArray<'local>, Problem> {
    let key = DeviceKey::generate()?;
    Ok(env.byte_array_from_slice(key.as_bytes())?)
}

/// Starts everything. Returns why it doesn't work, if it doesn't.
fn start<'local>(
    env: &mut Env<'local>,
    _: JClass<'local>,
    settings: JByteArray<'local>,
    key: JByteArray<'local>,
    listener: JObject<'local>,
) -> Result<JString<'local>, Problem> {
    let settings: Start = serde_json::from_slice(&env.convert_byte_array(&settings)?)?;
    let key = env.convert_byte_array(&key)?;
    let listener = env.new_global_ref(listener)?;
    let vm = env.get_java_vm()?;
    let show = move |show: Show| {
        let told = vm.attach_current_thread(|env| {
            let bytes = env.byte_array_from_slice(&serde_json::to_vec(&show)?)?;
            let to = jni_sig!((show: [jbyte]) -> void);
            env.call_method(&listener, jni_str!("show"), to, &[JValue::Object(&bytes)])?;
            Ok::<_, Problem>(())
        });
        if let Err(problem) = told {
            tracing::error!("can't tell Kotlin anything: {problem}");
        }
    };
    let started =
        DeviceKey::keep(&settings.folder, &key).and_then(|_| Phone::start(settings, show));
    match started {
        Ok(phone) => {
            *PHONE.lock().unwrap_or_else(PoisonError::into_inner) = Some(phone);
            Ok(JString::null())
        }
        Err(error) => Ok(env.new_string(error.to_string())?),
    }
}

fn order<'local>(
    env: &mut Env<'local>,
    _: JClass<'local>,
    order: JByteArray<'local>,
) -> Result<(), Problem> {
    let order = serde_json::from_slice(&env.convert_byte_array(&order)?)?;
    let phone = PHONE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(phone) = &*phone {
        phone.order(order);
    }
    Ok(())
}

/// Kotlin gets it as an exception.
#[derive(Debug)]
enum Problem {
    Java(Error),
    Json(serde_json::Error),
    System(io::Error),
}

impl std::error::Error for Problem {}

impl std::fmt::Display for Problem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Java(error) => error.fmt(formatter),
            Self::Json(error) => error.fmt(formatter),
            Self::System(error) => error.fmt(formatter),
        }
    }
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self::Java(error)
    }
}

impl From<serde_json::Error> for Problem {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        Self::System(error)
    }
}

// Android's log.

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

fn start_log() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let level = match cfg!(debug_assertions) {
            true => Level::DEBUG,
            false => Level::INFO,
        };
        let log = tracing_subscriber::fmt()
            .with_max_level(level)
            .with_ansi(false)
            .without_time()
            .with_level(false)
            .with_writer(Log);
        log.init();
        // Android throws away what goes to the usual places.
        panic::set_hook(Box::new(|panic| tracing::error!("crashed: {panic}")));
    });
}

struct Log;

/// One line of the log. It's there when this is gone.
struct Line {
    priority: c_int,
    text: Vec<u8>,
}

impl<'a> MakeWriter<'a> for Log {
    type Writer = Line;

    fn make_writer(&'a self) -> Line {
        Line {
            priority: 4,
            text: Vec::new(),
        }
    }

    fn make_writer_for(&'a self, about: &Metadata<'_>) -> Line {
        Line {
            // As in `android/log.h`.
            priority: match *about.level() {
                Level::ERROR => 6,
                Level::WARN => 5,
                Level::INFO => 4,
                Level::DEBUG => 3,
                Level::TRACE => 2,
            },
            text: Vec::new(),
        }
    }
}

impl Write for Line {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.text.extend(bytes.iter().filter(|byte| **byte != 0));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        let text = CString::new(std::mem::take(&mut self.text)).unwrap_or_default();
        // SAFETY: both are texts that end with a zero, and Android copies them.
        unsafe { __android_log_write(self.priority, TAG.as_ptr(), text.as_ptr()) };
    }
}
