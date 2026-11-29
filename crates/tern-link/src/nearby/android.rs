//! Bonjour as Android gives it to an app: the system's own discovery service (`NsdManager`),
//! which speaks on the network itself, so the app holds no multicast lock of its own. Its
//! answers come to listeners that Java calls, implemented here in Rust (`nsh::proxy`), in the
//! NSH app this runs in. A phone is never a host, so it only looks.

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use nsh::{
    jni::{
        JNIEnv,
        errors::Result,
        objects::{GlobalRef, JByteArray, JObject, JObjectArray, JString, JValue},
    },
    proxy,
};

/// The system's name for its discovery service, and for the kind of service it looks for.
const DISCOVERY: &str = "servicediscovery";
const DNS_SD: i32 = 1;
const LISTENS: &str = "android.net.nsd.NsdManager$DiscoveryListener";
const RESOLVES: &str = "android.net.nsd.NsdManager$ResolveListener";
/// How long one host is given to say what it holds: Android asks the network again, where
/// Apple's daemon often answers from what it keeps.
const RESOLVE: Duration = Duration::from_secs(2);

/// Never made: a phone does not announce itself.
pub(super) struct Announced;

pub(super) fn announce(_name: &str, _port: u16, _said: &[(&str, String)]) -> Option<Announced> {
    None
}

/// The system's discovery service, from the application's context, which NSH keeps for the
/// life of the process.
fn manager(env: &mut JNIEnv<'_>) -> Result<GlobalRef> {
    let context = ndk_context::android_context().context();
    // SAFETY: a global reference NSH made and never deletes; nothing here deletes it either.
    let context = unsafe { JObject::from_raw(context.cast()) };
    let name = env.new_string(DISCOVERY)?;
    let signature = "(Ljava/lang/String;)Ljava/lang/Object;";
    let manager = env.call_method(&context, "getSystemService", signature, &[JValue::Object(&name)])?.l()?;
    env.new_global_ref(manager)
}

/// The first argument Java called a listener with: the service it is about.
fn first<'local>(env: &mut JNIEnv<'local>, args: &JObjectArray<'_>) -> Result<JObject<'local>> {
    env.get_object_array_element(args, 0)
}

/// What a resolved service says of itself: what Tern's hosts write, as text.
fn said(env: &mut JNIEnv<'_>, service: &JObject<'_>) -> Result<Vec<(String, String)>> {
    let attributes = env.call_method(service, "getAttributes", "()Ljava/util/Map;", &[])?.l()?;
    let mut said = Vec::new();
    for key in ["id", "at"] {
        let name = env.new_string(key)?;
        let signature = "(Ljava/lang/Object;)Ljava/lang/Object;";
        let value = env.call_method(&attributes, "get", signature, &[JValue::Object(&name)])?.l()?;
        if !value.is_null() {
            let bytes = env.convert_byte_array(JByteArray::from(value))?;
            said.push((key.to_owned(), String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    Ok(said)
}

/// A service's name, which tells one host from another.
fn name_of(env: &mut JNIEnv<'_>, service: &JObject<'_>) -> Result<String> {
    let name = env.call_method(service, "getServiceName", "()Ljava/lang/String;", &[])?.l()?;
    Ok(env.get_string(&JString::from(name))?.into())
}

/// What one service found says of itself, asked of the system and waited for.
fn resolve(manager: &GlobalRef, service: &GlobalRef) -> Option<Vec<(String, String)>> {
    let (answers, answer) = mpsc::channel();
    let asking = nsh::with_env(|env| {
        let listener = proxy::implement(env, &[RESOLVES], move |env, method, args| {
            let heard = match method {
                "onServiceResolved" => {
                    let service = first(env, args)?;
                    said(env, &service)?
                }
                _ => Vec::new(),
            };
            let _ = answers.send(heard);
            Ok(None)
        })?;
        let signature = "(Landroid/net/nsd/NsdServiceInfo;Landroid/net/nsd/NsdManager$ResolveListener;)V";
        let given = [JValue::Object(service.as_obj()), JValue::Object(listener.as_obj())];
        env.call_method(manager, "resolveService", signature, &given)?;
        Ok(listener)
    });
    let listener = asking.ok()?;
    let heard = answer.recv_timeout(RESOLVE).ok().filter(|heard: &Vec<_>| !heard.is_empty());
    drop(listener);
    heard
}

/// Android's discovery service asks nobody's leave to look.
pub(super) fn look(
    least: Duration,
    longest: Duration,
    quiet: Duration,
) -> std::result::Result<Vec<Vec<(String, String)>>, super::NotAllowed> {
    Ok(heard(least, longest, quiet))
}

fn heard(least: Duration, longest: Duration, quiet: Duration) -> Vec<Vec<(String, String)>> {
    let (finds, found) = mpsc::channel::<(String, GlobalRef)>();
    let started = nsh::with_env(|env| {
        let manager = manager(env)?;
        let listener = proxy::implement(env, &[LISTENS], move |env, method, args| {
            if method == "onServiceFound" {
                let service = first(env, args)?;
                let name = name_of(env, &service)?;
                let _ = finds.send((name, env.new_global_ref(service)?));
            }
            Ok(None)
        })?;
        let kind = env.new_string(super::SERVICE)?;
        let signature = "(Ljava/lang/String;ILandroid/net/nsd/NsdManager$DiscoveryListener;)V";
        let given = [JValue::Object(&kind), JValue::Int(DNS_SD), JValue::Object(listener.as_obj())];
        env.call_method(&manager, "discoverServices", signature, &given)?;
        Ok((manager, listener))
    });
    let Ok((manager, listener)) = started else { return Vec::new() };
    let (began, deadline) = (Instant::now(), Instant::now() + longest);
    let (mut services, mut last) = (Vec::<(String, GlobalRef)>::new(), None::<Instant>);
    loop {
        let until = last.map_or(deadline, |last| (last + quiet).max(began + least).min(deadline));
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match found.recv_timeout(left) {
            Ok((name, service)) => {
                if !services.iter().any(|(known, _)| *known == name) {
                    services.push((name, service));
                }
                last = Some(Instant::now());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = nsh::with_env(|env| {
        let signature = "(Landroid/net/nsd/NsdManager$DiscoveryListener;)V";
        env.call_method(&manager, "stopServiceDiscovery", signature, &[JValue::Object(listener.as_obj())]).map(drop)
    });
    drop(listener);
    // The system resolves one service at a time.
    services.iter().filter_map(|(_, service)| resolve(&manager, service)).collect()
}
