use std::net::{Ipv4Addr, SocketAddrV4};

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{header, StatusCode};
use jf_db::ItemQuery;
use serde::Serialize;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tracing::{debug, warn};

use crate::error::ApiError;
use crate::extractors::AuthUser;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/Dlna/ProfileInfos", get(profile_infos))
        .route("/dlna/{server_id}/description.xml", get(device_description))
        .route(
            "/dlna/{server_id}/contentdirectory/contentdirectory.xml",
            get(content_directory_scpd),
        )
        .route(
            "/dlna/{server_id}/contentdirectory/control",
            post(content_directory_control),
        )
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct DeviceProfileInfoDto {
    id: String,
    name: String,
    #[serde(rename = "Type")]
    profile_type: String,
}

async fn profile_infos(_auth: AuthUser) -> Json<Vec<DeviceProfileInfoDto>> {
    Json(vec![DeviceProfileInfoDto {
        id: "default-dlna".to_string(),
        name: "Default DLNA Profile".to_string(),
        profile_type: "System".to_string(),
    }])
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

async fn ensure_dlna_server_id(state: &AppState, server_id: &str) -> Result<String, ApiError> {
    if !state.dlna_enabled {
        return Err(ApiError::NotFound("DLNA is disabled".to_string()));
    }
    if server_id.is_empty()
        || server_id.len() > 64
        || !server_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(ApiError::NotFound("Invalid server id".to_string()));
    }
    if let Some(configured) = state.db.get_config("server_id").await?
        && !configured.is_empty()
        && configured != server_id
    {
        return Err(ApiError::NotFound("Unknown server id".to_string()));
    }
    Ok(xml_escape(server_id))
}

async fn device_description(
    State(state): State<AppState>,
    Path(server_id): Path<String>,
) -> Result<Response, ApiError> {
    let safe_id = ensure_dlna_server_id(&state, &server_id).await?;
    let server_name = xml_escape(
        &state
            .db
            .get_config("server_name")
            .await?
            .unwrap_or_else(|| "Jellyfin Rust".to_string()),
    );
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <device>
    <deviceType>urn:schemas-upnp-org:device:MediaServer:1</deviceType>
    <friendlyName>{server_name}</friendlyName>
    <manufacturer>Jellyfin</manufacturer>
    <modelName>Jellyfin Rust Server</modelName>
    <UDN>uuid:{safe_id}</UDN>
    <serviceList>
      <service>
        <serviceType>urn:schemas-upnp-org:service:ContentDirectory:1</serviceType>
        <serviceId>urn:upnp-org:serviceId:ContentDirectory</serviceId>
        <SCPDURL>/dlna/{safe_id}/contentdirectory/contentdirectory.xml</SCPDURL>
        <controlURL>/dlna/{safe_id}/contentdirectory/control</controlURL>
        <eventSubURL>/dlna/{safe_id}/contentdirectory/events</eventSubURL>
      </service>
    </serviceList>
  </device>
</root>"#
    );
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/xml; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
        ],
        xml,
    )
        .into_response())
}

async fn content_directory_scpd(
    State(state): State<AppState>,
    Path(server_id): Path<String>,
) -> Result<Response, ApiError> {
    let _ = ensure_dlna_server_id(&state, &server_id).await?;
    let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<scpd xmlns="urn:schemas-upnp-org:service-1-0">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <actionList><action><name>Browse</name></action></actionList>
</scpd>"#;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/xml; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
        ],
        xml,
    )
        .into_response())
}

async fn content_directory_control(
    State(state): State<AppState>,
    Path(server_id): Path<String>,
) -> Result<Response, ApiError> {
    let _ = ensure_dlna_server_id(&state, &server_id).await?;
    let (items, total) = state
        .db
        .query_items(&ItemQuery {
            include_item_types: vec!["Movie".into(), "Episode".into(), "Audio".into()],
            limit: Some(50),
            ..Default::default()
        })
        .await?;

    let mut didl_items = String::new();
    for item in &items {
        let upnp_class = if item.item_type == "Audio" {
            "object.item.audioItem.musicTrack"
        } else {
            "object.item.videoItem.movie"
        };
        // Double-escape: once for inner DIDL-Lite XML, once for outer SOAP <Result> text
        let escaped_name = xml_escape(&xml_escape(&item.name));
        let escaped_id = xml_escape(&xml_escape(&item.id));
        didl_items.push_str(&format!(
            "&lt;item id=&quot;{}&quot; parentID=&quot;0&quot; restricted=&quot;1&quot;&gt;\
             &lt;dc:title&gt;{}&lt;/dc:title&gt;\
             &lt;upnp:class&gt;{}&lt;/upnp:class&gt;\
             &lt;/item&gt;",
            escaped_id, escaped_name, upnp_class
        ));
    }

    let soap = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
  <s:Body>
    <u:BrowseResponse xmlns:u="urn:schemas-upnp-org:service:ContentDirectory:1">
      <Result>&lt;DIDL-Lite xmlns=&quot;urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/&quot; xmlns:dc=&quot;http://purl.org/dc/elements/1.1/&quot; xmlns:upnp=&quot;urn:schemas-upnp-org:metadata-1-0/upnp/&quot;&gt;{didl_items}&lt;/DIDL-Lite&gt;</Result>
      <NumberReturned>{}</NumberReturned>
      <TotalMatches>{total}</TotalMatches>
      <UpdateID>1</UpdateID>
    </u:BrowseResponse>
  </s:Body>
</s:Envelope>"#,
        items.len()
    );

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/xml; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
        ],
        soap,
    )
        .into_response())
}

pub fn spawn_ssdp_responder(server_id: String, http_port: u16) {
    tokio::spawn(async move {
        let Ok(socket) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) else {
            return;
        };
        let _ = socket.set_reuse_address(true);
        let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 1900);
        if let Err(e) = socket.bind(&addr.into()) {
            warn!(error = %e, "DLNA SSDP: could not bind UDP port 1900 (skipping SSDP)");
            return;
        }
        let multicast = Ipv4Addr::new(239, 255, 255, 250);
        let _ = socket.join_multicast_v4(&multicast, &Ipv4Addr::UNSPECIFIED);
        let _ = socket.set_nonblocking(true);

        let Ok(udp) = UdpSocket::from_std(socket.into()) else {
            return;
        };
        debug!("DLNA SSDP responder listening on 239.255.255.250:1900");
        let mut buf = [0u8; 2048];
        while let Ok((len, peer)) = udp.recv_from(&mut buf).await {
            let msg = String::from_utf8_lossy(&buf[..len]);
            if msg.starts_with("M-SEARCH")
                && (msg.contains("MediaServer") || msg.contains("ssdp:all"))
            {
                let response = format!(
                    "HTTP/1.1 200 OK\r\n\
                     CACHE-CONTROL: max-age=1800\r\n\
                     EXT:\r\n\
                     LOCATION: http://127.0.0.1:{http_port}/dlna/{server_id}/description.xml\r\n\
                     SERVER: JellyfinRust/0.1 UPnP/1.0\r\n\
                     ST: urn:schemas-upnp-org:device:MediaServer:1\r\n\
                     USN: uuid:{server_id}::urn:schemas-upnp-org:device:MediaServer:1\r\n\r\n"
                );
                let _ = udp.send_to(response.as_bytes(), peer).await;
            }
        }
    });
}
