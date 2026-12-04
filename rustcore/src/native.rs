use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;
use zbus::blocking::{Connection, connection::Builder};
use crate::remote::Endpoint;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
// A service may wait for the user to complete its own authorization dialog.
const USER_CALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

impl crate::remote::ElevatedConnection {
    pub fn call(&self, dest: &str, path: &str, iface: &str, member: &str, sig: &str, args: &Value) -> Result<Value, String> {
        super::do_call(&self.connection, dest, path, iface, member, sig, args, None).map_err(|error| {
            if error.starts_with("org.") && !error.starts_with("org.freedesktop.DBus.Error.NoReply")
                && !error.starts_with("org.freedesktop.DBus.Error.Disconnected")
                && !error.starts_with("org.freedesktop.DBus.Error.Timeout") { error }
            else { format!("授权操作结果未知，请勿直接重试：{error}") }
        })
    }
}

pub struct Inspector(Connection, Endpoint, bool);

pub(crate) fn connection(endpoint: &Endpoint) -> Result<Connection, String> {
    connect_with_timeout(endpoint, PROBE_TIMEOUT)
}

fn connect_with_timeout(endpoint: &Endpoint, timeout: Duration) -> Result<Connection, String> {
    let builder = Builder::address(endpoint.address()?).map_err(|e| e.to_string())?
        .method_timeout(timeout);
    let builder = if endpoint.remote.is_some() {
        builder.auth_mechanism(zbus::connection::AuthMechanism::Anonymous)
    } else { builder };
    builder.build().map_err(|e| e.to_string())
}

fn local_system(timeout: Duration) -> Result<Connection, String> {
    Builder::address("unix:path=/run/dbus/system_bus_socket")
        .and_then(|builder| builder.method_timeout(timeout).build()).map_err(|e| e.to_string())
}

pub fn monitor_local_system(emit: impl FnMut(&[Value]), stop: Arc<AtomicBool>) {
    super::monitor_loop(local_system(PROBE_TIMEOUT), Some("本机管理员"), emit, stop);
}

impl Inspector {
    pub fn connect(endpoint: &Endpoint) -> Result<Self, String> {
        connection(endpoint).map(|conn| Self(conn, endpoint.clone(), false))
    }

    pub fn connect_for_user_call(endpoint: &Endpoint) -> Result<Self, String> {
        let interactive = endpoint.remote.is_none() && endpoint.bus == "system";
        connect_with_timeout(endpoint, USER_CALL_TIMEOUT).map(|conn| Self(conn, endpoint.clone(), interactive))
    }

    pub fn call_system_once(dest: &str, path: &str, iface: &str, member: &str, sig: &str, args: &Value) -> Result<Value, String> {
        let conn = local_system(USER_CALL_TIMEOUT)?;
        super::do_call(&conn, dest, path, iface, member, sig, args, None)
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
        super::do_call(&self.0, dest, path, iface, member, sig, args, self.2.then_some(USER_CALL_TIMEOUT))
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
        receive: impl FnMut(&[Value]) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn(move || (connection(&endpoint), None), receive)
    }

    pub fn start_elevated(bridge: crate::remote::ElevatedConnection, receive: impl FnMut(&[Value]) -> bool + Send + 'static) -> io::Result<Self> {
        Self::spawn(move || (Ok(bridge.connection.clone()), Some(bridge)), receive)
    }

    fn spawn(
        connect: impl FnOnce() -> (Result<Connection, String>, Option<crate::remote::ElevatedConnection>) + Send + 'static,
        mut receive: impl FnMut(&[Value]) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        thread::Builder::new()
            .name("sonde-monitor".into())
            .spawn(move || {
                if cancelled.load(Ordering::Relaxed) { return; }
                let (connection, _bridge) = connect();
                super::monitor_loop(
                    connection, _bridge.as_ref().map(|_| "远端管理员"),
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
