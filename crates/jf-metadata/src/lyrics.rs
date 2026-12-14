use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct LyricLineDto {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
#[derive(utoipa::ToSchema)]
pub struct LyricDto {
    pub lyrics: Vec<LyricLineDto>,
}

/// Port of `MediaBrowser.Providers.Lyric.LrcLyricParser`.
pub fn parse_lrc_str(content: &str) -> LyricDto {
    let mut lines = Vec::new();
    for raw in content.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[')
            && let Some((ts, text)) = rest.split_once(']')
            && let Some((m_s, s_s)) = ts.split_once(':')
            && let (Ok(m), Ok(s)) = (m_s.parse::<f64>(), s_s.parse::<f64>())
        {
            let ticks = ((m * 60.0 + s) * 10_000_000.0) as i64;
            lines.push(LyricLineDto {
                text: text.trim().to_string(),
                start: Some(ticks),
            });
            continue;
        }
        if !trimmed.starts_with('[') {
            lines.push(LyricLineDto {
                text: trimmed.to_string(),
                start: None,
            });
        }
    }
    LyricDto { lyrics: lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synced_lrc_lyrics() {
        let lrc = "[00:12.50] First line\n[01:02.00] Second line\n";
        let dto = parse_lrc_str(lrc);
        assert_eq!(dto.lyrics.len(), 2);
        assert_eq!(dto.lyrics[0].text, "First line");
        assert_eq!(dto.lyrics[0].start, Some(125_000_000));
        assert_eq!(dto.lyrics[1].start, Some(620_000_000));
    }
}
