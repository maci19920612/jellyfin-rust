#![allow(dead_code)]
use yew::prelude::*;

fn svg_icon(path: &'static str, size: u32) -> Html {
    html! {
        <svg
            width={size.to_string()}
            height={size.to_string()}
            viewBox="0 0 24 24"
            fill="currentColor"
            aria-hidden="true"
            style="display:block;flex-shrink:0;"
        >
            <path d={path} />
        </svg>
    }
}

const JELLYFIN_RUST_LOGO_DATA_URI: &str = "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 512 512' fill='none'><defs><linearGradient id='g' x1='110' y1='60' x2='410' y2='460' gradientUnits='userSpaceOnUse'><stop offset='0%25' stop-color='%23FFAE34'/><stop offset='52%25' stop-color='%23F75C03'/><stop offset='100%25' stop-color='%23C83200'/></linearGradient></defs><path fill-rule='evenodd' clip-rule='evenodd' fill='url(%23g)' d='M256 26C188 26 20 340 54 416C88 492 424 492 458 416C492 340 324 26 256 26ZM256 132C216 132 108 334 130 380C152 426 360 426 382 380C404 334 296 132 256 132Z'/><path fill='url(%23g)' d='M256 226C235 226 178 332 190 356C202 380 310 380 322 356C334 332 277 226 256 226Z'/></svg>";

pub fn jellyfin_logo(size: u32) -> Html {
    html! {
        <img
            src={JELLYFIN_RUST_LOGO_DATA_URI}
            width={size.to_string()}
            height={size.to_string()}
            alt=""
            aria-hidden="true"
            class="jf-brand-logo"
            style={format!("width:{size}px;height:{size}px;display:block;flex-shrink:0;")}
        />
    }
}

pub fn page_spinner(label: &'static str) -> Html {
    html! {
        <div class="jf-page-spinner-wrap" role="status" aria-label={label}>
            <div class="jf-page-spinner" />
        </div>
    }
}

pub fn favorite(size: u32) -> Html {
    svg_icon("M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35z", size)
}

pub fn movie(size: u32) -> Html {
    svg_icon("M18 4l2 4h-3l-2-4h-2l2 4h-3l-2-4H8l2 4H7L5 4H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V4h-4z", size)
}

pub fn tv(size: u32) -> Html {
    svg_icon("M21 3H3c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h5v2h8v-2h5c1.1 0 1.99-.9 1.99-2L23 5c0-1.1-.9-2-2-2zm0 14H3V5h18v12z", size)
}

pub fn music_note(size: u32) -> Html {
    svg_icon("M12 3v10.55c-.59-.34-1.27-.55-2-.55-2.21 0-4 1.79-4 4s1.79 4 4 4 4-1.79 4-4V7h4V3h-6z", size)
}

pub fn folder(size: u32) -> Html {
    svg_icon("M10 4H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z", size)
}

pub fn groups(size: u32) -> Html {
    svg_icon("M12 12.75c1.63 0 3.07.39 4.24.9 1.08.48 1.76 1.56 1.76 2.73V18H6v-1.61c0-1.18.68-2.26 1.76-2.73 1.17-.52 2.61-.91 4.24-.91zM4 13c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm1.13 1.1c-.37-.06-.74-.1-1.13-.1-.99 0-1.93.21-2.78.58C.48 14.9 0 15.62 0 16.43V18h4.5v-1.61c0-.83.23-1.61.63-2.29zM20 13c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm4 3.43c0-.81-.48-1.53-1.22-1.85-.85-.37-1.79-.58-2.78-.58-.39 0-.76.04-1.13.1.4.68.63 1.46.63 2.29V18H24v-1.57zM12 6c1.66 0 3 1.34 3 3s-1.34 3-3 3-3-1.34-3-3 1.34-3 3-3z", size)
}

pub fn live_tv(size: u32) -> Html {
    svg_icon("M21 6h-7.59l3.29-3.29L16 2l-4 4-4-4-.71.71L10.59 6H3c-1.1 0-2 .89-2 2v12c0 1.1.9 2 2 2h18c1.1 0 2-.9 2-2V8c0-1.11-.9-2-2-2zm0 14H3V8h18v12zM9 10v8l7-4z", size)
}

pub fn search(size: u32) -> Html {
    svg_icon("M15.5 14h-.79l-.28-.27C15.41 12.59 16 11.11 16 9.5 16 5.91 13.09 3 9.5 3S3 5.91 3 9.5 5.91 16 9.5 16c1.61 0 3.09-.59 4.23-1.57l.27.28v.79l5 4.99L20.49 19l-4.99-5zm-6 0C7.01 14 5 11.99 5 9.5S7.01 5 9.5 5 14 7.01 14 9.5 11.99 14 9.5 14z", size)
}

pub fn play_arrow(size: u32) -> Html {
    svg_icon("M8 5v14l11-7z", size)
}

pub fn pause(size: u32) -> Html {
    svg_icon("M6 19h4V5H6v14zm8-14v14h4V5h-4z", size)
}

pub fn skip_previous(size: u32) -> Html {
    svg_icon("M6 6h2v12H6zm3.5 6l8.5 6V6z", size)
}

pub fn skip_next(size: u32) -> Html {
    svg_icon("M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z", size)
}

pub fn fast_rewind(size: u32) -> Html {
    svg_icon("M11 18V6l-8.5 6 8.5 6zm.5-6l8.5 6V6l-8.5 6z", size)
}

pub fn fast_forward(size: u32) -> Html {
    svg_icon("M4 18l8.5-6L4 6v12zm9-12v12l8.5-6L13 6z", size)
}

pub fn replay(size: u32) -> Html {
    svg_icon("M12 5V1L7 6l5 5V7c3.31 0 6 2.69 6 6s-2.69 6-6 6-6-2.69-6-6H4c0 4.42 3.58 8 8 8s8-3.58 8-8-3.58-8-8-8z", size)
}

pub fn shuffle(size: u32) -> Html {
    svg_icon("M10.59 9.17L5.41 4 4 5.41l5.17 5.17 1.42-1.41zM14.5 4l2.04 2.04L4 18.59 5.41 20 17.96 7.46 20 9.5V4h-5.5zm.33 9.41l-1.41 1.41 3.13 3.13L14.5 20H20v-5.5l-2.04 2.04-3.13-3.13z", size)
}

pub fn check(size: u32) -> Html {
    svg_icon("M9 16.17L4.83 12l-1.42 1.41L9 19 21 7l-1.41-1.41z", size)
}

pub fn closed_caption(size: u32) -> Html {
    svg_icon("M19 4H5c-1.11 0-2 .9-2 2v12c0 1.1.89 2 2 2h14c1.1 0 2-.9 2-2V6c0-1.1-.9-2-2-2zm-8 7H9.5v-.5h-2v3h2V13H11v1c0 .55-.45 1-1 1H7c-.55 0-1-.45-1-1v-4c0-.55.45-1 1-1h3c.55 0 1 .45 1 1v1zm7 0h-1.5v-.5h-2v3h2V13H18v1c0 .55-.45 1-1 1h-3c-.55 0-1-.45-1-1v-4c0-.55.45-1 1-1h3c.55 0 1 .45 1 1v1z", size)
}

pub fn audiotrack(size: u32) -> Html {
    svg_icon("M12 3v9.28c-.47-.17-.97-.28-1.5-.28C8.01 12 6 14.01 6 16.5S8.01 21 10.5 21c2.31 0 4.2-1.75 4.45-4H15V6h4V3h-7z", size)
}

pub fn volume_up(size: u32) -> Html {
    svg_icon("M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z", size)
}

pub fn volume_off(size: u32) -> Html {
    svg_icon("M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3L3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z", size)
}

pub fn settings(size: u32) -> Html {
    svg_icon("M19.14 12.94c.04-.3.06-.61.06-.94 0-.32-.02-.64-.07-.94l2.03-1.58c.18-.14.23-.41.12-.61l-1.92-3.32c-.12-.22-.37-.29-.59-.22l-2.39.96c-.5-.38-1.03-.7-1.62-.94l-.36-2.54c-.04-.24-.24-.41-.48-.41h-3.84c-.24 0-.43.17-.47.41l-.36 2.54c-.59.24-1.13.57-1.62.94l-2.39-.96c-.22-.08-.47 0-.59.22L2.74 8.87c-.12.21-.08.47.12.61l2.03 1.58c-.05.3-.09.63-.09.94s.02.64.07.94l-2.03 1.58c-.18.14-.23.41-.12.61l1.92 3.32c.12.22.37.29.59.22l2.39-.96c.5.38 1.03.7 1.62.94l.36 2.54c.05.24.24.41.48.41h3.84c.24 0 .44-.17.47-.41l.36-2.54c.59-.24 1.13-.56 1.62-.94l2.39.96c.22.08.47 0 .59-.22l1.92-3.32c.12-.22.07-.47-.12-.61l-2.01-1.58zM12 15.6c-1.98 0-3.6-1.62-3.6-3.6s1.62-3.6 3.6-3.6 3.6 1.62 3.6 3.6-1.62 3.6-3.6 3.6z", size)
}

pub fn fullscreen(size: u32) -> Html {
    svg_icon("M7 14H5v5h5v-2H7v-3zm-2-4h2V7h3V5H5v5zm12 7h-3v2h5v-5h-2v3zM14 5v2h3v3h2V5h-5z", size)
}

pub fn cast(size: u32) -> Html {
    svg_icon("M21 3H3c-1.1 0-2 .9-2 2v3h2V5h18v14h-7v2h7c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zM1 18v3h3c0-1.66-1.34-3-3-3zm0-4v2c2.76 0 5 2.24 5 5h2c0-3.87-3.13-7-7-7zm0-4v2c4.97 0 9 4.03 9 9h2c0-6.08-4.93-11-11-11z", size)
}

pub fn cast_connected(size: u32) -> Html {
    svg_icon("M1 18v3h3c0-1.66-1.34-3-3-3zm0-4v2c2.76 0 5 2.24 5 5h2c0-3.87-3.13-7-7-7zm18-7H5v1.63c3.96 1.28 7.09 4.41 8.37 8.37H19V7zM1 10v2c4.97 0 9 4.03 9 9h2c0-6.08-4.93-11-11-11zm20-7H3c-1.1 0-2 .9-2 2v3h2V5h18v14h-7v2h7c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2z", size)
}

pub fn arrow_back(size: u32) -> Html {
    svg_icon("M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20v-2z", size)
}

pub fn filter_list(size: u32) -> Html {
    svg_icon("M10 18h4v-2h-4v2zM3 6v2h18V6H3zm3 7h12v-2H6v2z", size)
}

pub fn sort(size: u32) -> Html {
    svg_icon("M3 18h6v-2H3v2zM3 6v2h18V6H3zm0 7h12v-2H3v2z", size)
}

pub fn view_module(size: u32) -> Html {
    svg_icon("M4 11h5V5H4v6zm0 7h5v-6H4v6zm6 0h5v-6h-5v6zm6 0h5v-6h-5v6zm-6-7h5V5h-5v6zm6-6v6h5V5h-5z", size)
}

pub fn view_list(size: u32) -> Html {
    svg_icon("M4 14h4v-4H4v4zm0 5h4v-4H4v4zM4 9h4V5H4v4zm5 5h12v-4H9v4zm0 5h12v-4H9v4zM9 5v4h12V5H9z", size)
}

pub fn refresh(size: u32) -> Html {
    svg_icon("M17.65 6.35C16.2 4.9 14.21 4 12 4c-4.42 0-7.99 3.58-7.99 8s3.57 8 7.99 8c3.73 0 6.84-2.55 7.73-6h-2.08c-.82 2.33-3.04 4-5.65 4-3.31 0-6-2.69-6-6s2.69-6 6-6c1.66 0 3.14.69 4.22 1.78L13 11h7V4l-2.35 2.35z", size)
}

pub fn dashboard(size: u32) -> Html {
    svg_icon("M3 13h8V3H3v10zm0 8h8v-6H3v6zm10 0h8V11h-8v10zm0-18v6h8V3h-8z", size)
}

pub fn logout(size: u32) -> Html {
    svg_icon("M17 7l-1.41 1.41L18.17 11H8v2h10.17l-2.58 2.58L17 17l5-5zM4 5h8V3H4c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h8v-2H4V5z", size)
}

pub fn star(size: u32) -> Html {
    svg_icon("M12 17.27L18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z", size)
}

pub fn keyboard_arrow_up(size: u32) -> Html {
    svg_icon("M7.41 15.41L12 10.83l4.59 4.58L18 14l-6-6-6 6z", size)
}

pub fn keyboard_arrow_down(size: u32) -> Html {
    svg_icon("M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6 1.41-1.41z", size)
}

pub fn chevron_left(size: u32) -> Html {
    svg_icon("M15.41 7.41L14 6l-6 6 6 6 1.41-1.41L10.83 12z", size)
}

pub fn chevron_right(size: u32) -> Html {
    svg_icon("M10 6L8.59 7.41 13.17 12l-4.58 4.59L10 18l6-6z", size)
}

pub fn more_vert(size: u32) -> Html {
    svg_icon("M12 8c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm0 2c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm0 6c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z", size)
}

pub fn edit(size: u32) -> Html {
    svg_icon("M3 17.25V21h3.75L17.81 9.94l-3.75-3.75L3 17.25zM20.71 7.04c.39-.39.39-1.02 0-1.41l-2.34-2.34a.9959.9959 0 0 0-1.41 0l-1.83 1.83 3.75 3.75 1.83-1.83z", size)
}

pub fn image_icon(size: u32) -> Html {
    svg_icon("M21 19V5c0-1.1-.9-2-2-2H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2zM8.5 13.5l2.5 3.01L14.5 12l4.5 6H5l3.5-4.5z", size)
}

pub fn info_icon(size: u32) -> Html {
    svg_icon("M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm1 15h-2v-6h2v6zm0-8h-2V7h2v2z", size)
}

pub fn download_icon(size: u32) -> Html {
    svg_icon("M19 9h-4V3H9v6H5l7 7 7-7zM5 18v2h14v-2H5z", size)
}

pub fn delete_icon(size: u32) -> Html {
    svg_icon("M6 19c0 1.1.9 2 2 2h8c1.1 0 2-.9 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z", size)
}

pub fn playlist_add(size: u32) -> Html {
    svg_icon("M14 10H2v2h12v-2zm0-4H2v2h12V6zm4 8v-4h-2v4h-4v2h4v4h2v-4h4v-2h-4zM2 16h8v-2H2v2z", size)
}

pub fn person(size: u32) -> Html {
    svg_icon("M12 12c2.21 0 4-1.79 4-4s-1.79-4-4-4-4 1.79-4 4 1.79 4 4 4zm0 2c-2.67 0-8 1.34-8 4v2h16v-2c0-2.66-5.33-4-8-4z", size)
}

pub fn home_icon(size: u32) -> Html {
    html! {
        <svg width={size.to_string()} height={size.to_string()} viewBox="0 0 24 24" fill="currentColor" aria-hidden="true" style="display:block;flex-shrink:0;">
            <polygon points="12,3 3,11 6,11 6,20 10,20 10,14 14,14 14,20 18,20 18,11 21,11" />
        </svg>
    }
}

pub fn play_circle(size: u32) -> Html {
    html! {
        <svg width={size.to_string()} height={size.to_string()} viewBox="0 0 24 24" fill="none" aria-hidden="true" style="display:block;flex-shrink:0;">
            <circle cx="12" cy="12" r="9.5" fill="currentColor" />
            <polygon points="10,8.2 16.5,12 10,15.8" fill="#181818" />
        </svg>
    }
}

pub fn keyboard_icon(size: u32) -> Html {
    html! {
        <svg width={size.to_string()} height={size.to_string()} viewBox="0 0 24 24" fill="none" aria-hidden="true" style="display:block;flex-shrink:0;">
            <rect x="2.5" y="5.5" width="19" height="13" rx="2" fill="currentColor" />
            <rect x="5" y="8" width="2" height="2" fill="#181818" />
            <rect x="8.5" y="8" width="2" height="2" fill="#181818" />
            <rect x="12" y="8" width="2" height="2" fill="#181818" />
            <rect x="15.5" y="8" width="3" height="2" fill="#181818" />
            <rect x="6" y="11.5" width="2" height="2" fill="#181818" />
            <rect x="9.5" y="11.5" width="2" height="2" fill="#181818" />
            <rect x="13" y="11.5" width="2" height="2" fill="#181818" />
            <rect x="8" y="15" width="8" height="1.8" fill="#181818" />
        </svg>
    }
}

pub fn quick_connect_icon(size: u32) -> Html {
    html! {
        <svg width={size.to_string()} height={size.to_string()} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" style="display:block;flex-shrink:0;">
            <rect x="7" y="2.5" width="11" height="19" rx="2" />
            <rect x="3" y="10.5" width="6.5" height="5.5" rx="1" fill="currentColor" stroke="none" />
            <path d="M4.5 10.5V8.8a1.8 1.8 0 0 1 3.6 0v1.7" />
        </svg>
    }
}

pub fn arrow_up(size: u32) -> Html {
    html! {
        <svg width={size.to_string()} height={size.to_string()} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" style="display:block;flex-shrink:0;">
            <polyline points="6 15 12 9 18 15" />
        </svg>
    }
}

pub fn arrow_down(size: u32) -> Html {
    html! {
        <svg width={size.to_string()} height={size.to_string()} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" style="display:block;flex-shrink:0;">
            <polyline points="6 9 12 15 18 9" />
        </svg>
    }
}

pub fn library_icon(collection_type: Option<&str>, size: u32) -> Html {
    match collection_type.unwrap_or("") {
        "movies" => movie(size),
        "tvshows" => tv(size),
        "music" => music_note(size),
        "homevideos" | "photos" => image_icon(size),
        "musicvideos" => movie(size),
        "livetv" => live_tv(size),
        _ => folder(size),
    }
}
