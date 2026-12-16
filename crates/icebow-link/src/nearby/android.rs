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

const DISCOVERY: &str = "servicediscovery";
const DNS_SD: i32 = 1;
const LISTENS: &str = "android.net.nsd.NsdManager$DiscoveryListener";
const RESOLVES: &str = "android.net.nsd.NsdManager$ResolveListener";
const RESOLVE: Duration = Duration::from_secs(2);

pub(super) struct Announced;

pub(super) fn announce(_name: &str, _port: u16, _said: &[(&str, String)]) -> Option<Announced> {
    None
}

fn manager(env: &mut JNIEnv<'_>) -> Result<GlobalRef> {
    let context = ndk_context::android_context().context();
    let context = unsafe { JObject::from_raw(context.cast()) };
    let name = env.new_string(DISCOVERY)?;
    let signature = "(Ljava/lang/String;)Ljava/lang/Object;";
    let manager = env.call_method(&context, "getSystemService", signature, &[JValue::Object(&name)])?.l()?;
    env.new_global_ref(manager)
}

fn first<'local>(env: &mut JNIEnv<'local>, args: &JObjectArray<'_>) -> Result<JObject<'local>> {
    env.get_object_array_element(args, 0)
}

fn said(env: &mut JNIEnv<'_>, service: &JObject<'_>) -> Result<Vec<(String, String)>> {
    let attributes = env.call_method(service, "getAttributes", "()Ljava/util/Map;", &[])?.l()?;
    let mut said = Vec::new();
    for key in ["id", "at", "pair"] {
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

fn name_of(env: &mut JNIEnv<'_>, service: &JObject<'_>) -> Result<String> {
    let name = env.call_method(service, "getServiceName", "()Ljava/lang/String;", &[])?.l()?;
    Ok(env.get_string(&JString::from(name))?.into())
}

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
    services.iter().filter_map(|(_, service)| resolve(&manager, service)).collect()
}
