use std::collections::HashMap;

use crate::error::CliError;
use crate::test_mode;
use futures_util::StreamExt;
use nils_common::env as shared_env;

const ENV_FORCE_AVAILABLE: &str = "AGENTS_SCREEN_RECORD_PORTAL_FORCE_AVAILABLE";
const ENV_FORCE_MISSING: &str = "AGENTS_SCREEN_RECORD_PORTAL_FORCE_MISSING";

pub const TEST_PIPEWIRE_NODE_ID: u32 = 4242;

const PORTAL_BUS_NAME: &str = "org.freedesktop.portal.Desktop";
const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const PORTAL_REQUEST_IFACE: &str = "org.freedesktop.portal.Request";

type PortalDict = HashMap<String, zbus::OwnedVariant>;
type PortalStream = (u32, PortalDict);
type PortalStreams = Vec<PortalStream>;

#[derive(Debug)]
pub struct PortalCapture {
    pub node_id: u32,
    pub pipewire_remote: Option<zbus::OwnedFd>,
}

fn ov_str(value: &str) -> zbus::OwnedVariant {
    zbus::OwnedVariant::from(zbus::Str::from(value))
}

pub fn ensure_portal_available() -> Result<(), CliError> {
    if shared_env::env_truthy(ENV_FORCE_AVAILABLE) {
        return Ok(());
    }
    if shared_env::env_truthy(ENV_FORCE_MISSING) {
        return Err(portal_missing_error());
    }

    zbus::block_on(check_portal())
}

async fn check_portal() -> Result<(), CliError> {
    let Ok(connection) = zbus::Connection::session().await else {
        return Err(CliError::runtime(
            "Wayland-only session detected but no DBus session bus is available (DBUS_SESSION_BUS_ADDRESS is unset).",
        ));
    };

    let proxy = zbus::Proxy::new(
        &connection,
        PORTAL_BUS_NAME,
        PORTAL_OBJECT_PATH,
        PORTAL_SCREENCAST_IFACE,
    )
    .await
    .map_err(|err| CliError::runtime(format!("failed to create portal proxy: {err}")))?;

    if let Err(err) = proxy.get_property::<u32>("version").await {
        let missing = matches!(
            &err,
            zbus::Error::FDO(error)
                if matches!(error.as_ref(), zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_))
        );
        if missing || err.to_string().contains(PORTAL_BUS_NAME) {
            return Err(portal_missing_error());
        }
        return Err(CliError::runtime(format!(
            "failed to query xdg-desktop-portal ScreenCast interface: {err}"
        )));
    }

    Ok(())
}

pub fn acquire_capture() -> Result<PortalCapture, CliError> {
    if test_mode::enabled() {
        return Ok(PortalCapture {
            node_id: TEST_PIPEWIRE_NODE_ID,
            pipewire_remote: None,
        });
    }

    ensure_portal_available()?;

    zbus::block_on(acquire_portal_capture())
}

async fn acquire_portal_capture() -> Result<PortalCapture, CliError> {
    let connection = zbus::Connection::session().await.map_err(|err| {
        CliError::runtime(format!(
            "failed to connect to DBus session bus for portal capture: {err}"
        ))
    })?;

    let proxy = zbus::Proxy::new(
        &connection,
        PORTAL_BUS_NAME,
        PORTAL_OBJECT_PATH,
        PORTAL_SCREENCAST_IFACE,
    )
    .await
    .map_err(|err| CliError::runtime(format!("failed to create portal proxy: {err}")))?;

    let session_handle = create_session(&connection, &proxy).await?;
    select_sources(&connection, &proxy, &session_handle).await?;
    let node_id = start_session(&connection, &proxy, &session_handle).await?;

    let pipewire_remote = proxy
        .call::<_, _, zbus::OwnedFd>(
            "OpenPipeWireRemote",
            &(
                session_handle.clone(),
                portal_options([("handle_token", ov_str(&token("pipewire")))]),
            ),
        )
        .await
        .map_err(|err| {
            CliError::runtime(format!("failed to open PipeWire remote via portal: {err}"))
        })?;

    Ok(PortalCapture {
        node_id,
        pipewire_remote: Some(pipewire_remote),
    })
}

pub fn acquire_pipewire_node_id() -> Result<u32, CliError> {
    Ok(acquire_capture()?.node_id)
}

async fn create_session(
    connection: &zbus::Connection,
    proxy: &zbus::Proxy<'_>,
) -> Result<zbus::OwnedObjectPath, CliError> {
    let options = portal_options([("session_handle_token", ov_str(&token("session")))]);
    let request = proxy
        .call::<_, _, zbus::OwnedObjectPath>("CreateSession", &(options,))
        .await
        .map_err(|err| CliError::runtime(format!("portal CreateSession failed: {err}")))?;

    let results = wait_request_response(connection, request).await?;
    parse_session_handle_from_results(&results).map_err(|err| {
        CliError::runtime(format!(
            "portal CreateSession response missing session_handle: {err}"
        ))
    })
}

async fn select_sources(
    connection: &zbus::Connection,
    proxy: &zbus::Proxy<'_>,
    session: &zbus::OwnedObjectPath,
) -> Result<(), CliError> {
    let options = portal_options([
        ("types", zbus::OwnedVariant::from(1u32 | 2u32)),
        ("multiple", zbus::OwnedVariant::from(false)),
        ("cursor_mode", zbus::OwnedVariant::from(2u32)),
        ("handle_token", ov_str(&token("select"))),
    ]);

    let request = proxy
        .call::<_, _, zbus::OwnedObjectPath>("SelectSources", &(session.clone(), options))
        .await
        .map_err(|err| CliError::runtime(format!("portal SelectSources failed: {err}")))?;

    let _ = wait_request_response(connection, request).await?;
    Ok(())
}

async fn start_session(
    connection: &zbus::Connection,
    proxy: &zbus::Proxy<'_>,
    session: &zbus::OwnedObjectPath,
) -> Result<u32, CliError> {
    let options = portal_options([("handle_token", ov_str(&token("start")))]);
    let request = proxy
        .call::<_, _, zbus::OwnedObjectPath>("Start", &(session.clone(), String::new(), options))
        .await
        .map_err(|err| CliError::runtime(format!("portal Start failed: {err}")))?;

    let results = wait_request_response(connection, request).await?;
    let streams = parse_streams_from_results(&results).map_err(|err| {
        CliError::runtime(format!("portal Start response missing streams: {err}"))
    })?;
    let (node_id, _) = streams
        .into_iter()
        .next()
        .ok_or_else(|| CliError::runtime("portal Start returned no streams"))?;
    Ok(node_id)
}

async fn wait_request_response(
    connection: &zbus::Connection,
    request_path: zbus::OwnedObjectPath,
) -> Result<PortalDict, CliError> {
    let request = zbus::Proxy::new(
        connection,
        PORTAL_BUS_NAME,
        request_path,
        PORTAL_REQUEST_IFACE,
    )
    .await
    .map_err(|err| CliError::runtime(format!("failed to create portal request proxy: {err}")))?;

    let mut stream = request
        .receive_signal("Response")
        .await
        .map_err(|err| CliError::runtime(format!("failed to wait for portal response: {err}")))?;

    let msg = stream
        .next()
        .await
        .ok_or_else(|| CliError::runtime("portal response stream ended unexpectedly"))?;

    let (code, results): (u32, PortalDict) = msg
        .body()
        .deserialize()
        .map_err(|err| CliError::runtime(format!("failed to decode portal response: {err}")))?;

    ensure_response_code_ok(code, results)
}

#[doc(hidden)]
pub fn parse_session_handle_from_results(
    dict: &PortalDict,
) -> Result<zbus::OwnedObjectPath, String> {
    dict_get_objpath(dict, "session_handle")
}

#[doc(hidden)]
pub fn parse_streams_from_results(dict: &PortalDict) -> Result<PortalStreams, String> {
    dict_get_streams(dict, "streams")
}

#[doc(hidden)]
pub fn ensure_response_code_ok(code: u32, results: PortalDict) -> Result<PortalDict, CliError> {
    if code != 0 {
        return Err(CliError::runtime(format!(
            "portal request failed or was cancelled (response={code})"
        )));
    }
    Ok(results)
}

fn dict_get_objpath(dict: &PortalDict, key: &str) -> Result<zbus::OwnedObjectPath, String> {
    let value = dict.get(key).ok_or_else(|| format!("missing key {key}"))?;
    let owned = value
        .try_clone()
        .map_err(|_| format!("failed to clone key {key}"))?;
    zbus::OwnedObjectPath::try_from(owned).map_err(|_| format!("key {key} has unexpected type"))
}

fn dict_get_streams(dict: &PortalDict, key: &str) -> Result<PortalStreams, String> {
    let value = dict.get(key).ok_or_else(|| format!("missing key {key}"))?;
    let owned = value
        .try_clone()
        .map_err(|_| format!("failed to clone key {key}"))?;
    Vec::try_from(owned).map_err(|_| format!("key {key} has unexpected type"))
}

fn token(kind: &str) -> String {
    format!("screen_record_{kind}_{}", std::process::id())
}

fn portal_options<const N: usize>(
    pairs: [(&'static str, zbus::OwnedVariant); N],
) -> HashMap<&'static str, zbus::OwnedVariant> {
    let mut out = HashMap::new();
    for (k, v) in pairs {
        out.insert(k, v);
    }
    out
}

fn portal_missing_error() -> CliError {
    CliError::runtime(
        "Wayland-only session detected but xdg-desktop-portal is missing.\n\
Install xdg-desktop-portal and a desktop backend (e.g. xdg-desktop-portal-gnome or xdg-desktop-portal-kde), then log out/in.\n\
Expected DBus service: org.freedesktop.portal.Desktop",
    )
}
