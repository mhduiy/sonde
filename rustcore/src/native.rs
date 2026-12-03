use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use zbus::blocking::{Connection, connection::Builder};
use crate::remote::Endpoint;

pub struct Inspector(Connection, Endpoint);

pub(crate) fn connection(endpoint: &Endpoint) -> Result<Connection, String> {
    let builder = Builder::address(endpoint.address()?).map_err(|e| e.to_string())?
        .method_timeout(Duration::from_secs(5));
    let builder = if endpoint.remote.is_some() {
        builder.auth_mechanism(zbus::connection::AuthMechanism::Anonymous)
    } else { builder };
    builder.build().map_err(|e| e.to_string())
}

impl Inspector {
    pub fn connect(endpoint: &Endpoint) -> Result<Self, String> {
        connection(endpoint).map(|conn| Self(conn, endpoint.clone()))
    }

    pub fn services(&self) -> Result<BTreeMap<String, bool>, String> {
        super::list_services(&self.0)
    }

    pub fn service_info(&self, name: &str) -> Result<Value, String> {
        let info = super::service_info(&self.0, &self.1, name)?;
        serde_json::from_str(&info).map_err(|error| error.to_string())
    }

    pub fn owner(&self, name: &str) -> Result<String, String> {
        let proxy = zbus::blocking::fdo::DBusProxy::new(&self.0).map_err(|e| e.to_string())?;
        let name = zbus::names::BusName::try_from(name).map_err(|e| e.to_string())?;
        proxy.get_name_owner(name).map(|name| name.to_string()).map_err(|e| e.to_string())
    }

    pub fn call(&self, dest: &str, path: &str, iface: &str, member: &str, sig: &str, args: &Value) -> Result<Value, String> {
        super::do_call(&self.0, dest, path, iface, member, sig, args)
    }

    pub fn read_property(&self, dest: &str, path: &str, iface: &str, name: &str) -> Result<Value, String> {
        let mut reply = self.call(dest, path, "org.freedesktop.DBus.Properties", "Get", "ss",
            &serde_json::json!([{ "text": iface }, { "text": name }]))?;
        reply.pointer_mut("/args/0/items/0/node").map(Value::take).filter(|value| !value.is_null())
            .ok_or_else(|| "返回体不含属性值".into())
    }

    pub fn introspect(&self, service: &str, path: &str) -> Result<String, String> {
        super::introspect(&self.0, service, path)
    }
}

pub fn type_tree(signature: &str) -> Result<Value, String> {
    super::sig::type_tree(signature)
}

pub struct Monitor(Arc<AtomicBool>);

impl Monitor {
    pub fn start(
        endpoint: Endpoint,
        mut receive: impl FnMut(&[Value]) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        thread::Builder::new()
            .name("sonde-monitor".into())
            .spawn(move || {
                super::monitor_loop(
                    endpoint,
                    |batch| {
                        if !cancelled.load(Ordering::Relaxed) && !receive(batch) {
                            cancelled.store(true, Ordering::Relaxed);
                        }
                    },
                    cancelled.clone(),
                );
            })?;
        Ok(Self(stop))
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}
