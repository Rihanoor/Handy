use anyhow::Result;
use log::{debug, error};
use std::collections::HashSet;
use std::io::Cursor;

/// Common developer terms that are frequently spoken inside Bangla sentences.
/// Keep this list intentionally small: OpenAI documents keywords as hints and
/// warns that irrelevant terms can cause words that were not spoken to appear.
const DEFAULT_TECHNICAL_KEYWORDS: &[&str] = &[
    "AI",
    "API",
    "OpenAI",
    "ChatGPT",
    "GPT",
    "Cloudflare",
    "Cloudflare Workers",
    "Messenger",
    "Messenger integration",
    "integration",
    "implement",
    "implementation",
    "webhook",
    "JavaScript",
    "TypeScript",
    "Node.js",
    "React",
    "Next.js",
    "GitHub",
];

fn is_gpt_transcribe_model(model: &str) -> bool {
    model.trim().eq_ignore_ascii_case("gpt-transcribe")
}

fn parse_language_hints(language: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut languages = Vec::new();

    for value in language.split([',', ';', ' ']) {
        let normalized = value
            .trim()
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_lowercase();
        if normalized.is_empty() || normalized == "auto" || !seen.insert(normalized.clone()) {
            continue;
        }
        languages.push(normalized);
    }

    // Existing installs persisted the original single-language default `bn`.
    // The external model flow is intended for Bangla-English code-switching, so
    // keep those users on the mixed-language behavior without a settings reset.
    if languages.iter().any(|value| value == "bn") && seen.insert("en".to_string()) {
        languages.push("en".to_string());
    }

    languages
}

fn build_gpt_transcribe_keywords(custom_words: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keywords = Vec::new();

    for value in custom_words
        .iter()
        .map(String::as_str)
        .chain(DEFAULT_TECHNICAL_KEYWORDS.iter().copied())
    {
        let keyword = value.trim();
        if keyword.is_empty()
            || keyword.contains(['<', '>', '\r', '\n'])
            || !seen.insert(keyword.to_lowercase())
        {
            continue;
        }
        keywords.push(keyword.to_string());
    }

    keywords
}

/// Converts f32 PCM audio samples (16kHz mono) to 16-bit PCM WAV bytes in memory.
pub fn encode_samples_to_wav_bytes(samples: &[f32]) -> Result<Vec<u8>, String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(&mut cursor, spec)
            .map_err(|e| format!("Failed to create WAV writer: {}", e))?;
        for &sample in samples {
            let sample_i16 = (sample * i16::MAX as f32) as i16;
            writer
                .write_sample(sample_i16)
                .map_err(|e| format!("Failed to write WAV sample: {}", e))?;
        }
        writer
            .finalize()
            .map_err(|e| format!("Failed to finalize WAV: {}", e))?;
    }
    Ok(cursor.into_inner())
}

/// Formats raw URL input into a valid audio transcription endpoint URL.
pub fn format_transcription_url(input_url: &str) -> String {
    let trimmed = input_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return "https://api.openai.com/v1/audio/transcriptions".to_string();
    }
    if trimmed.ends_with("/audio/transcriptions") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{}/audio/transcriptions", trimmed)
    } else if trimmed.contains("/v1/") {
        format!("{}/audio/transcriptions", trimmed)
    } else {
        format!("{}/v1/audio/transcriptions", trimmed)
    }
}

/// Transcribes audio samples using an external OpenAI-compatible Audio API model.
pub async fn transcribe_audio_via_external_api(
    url: &str,
    api_key: &str,
    model: &str,
    language: &str,
    prompt: &str,
    custom_words: &[String],
    samples: &[f32],
) -> Result<String, String> {
    if samples.is_empty() {
        return Err("No audio samples were recorded.".to_string());
    }

    let wav_bytes = encode_samples_to_wav_bytes(samples)?;
    let endpoint_url = format_transcription_url(url);
    let client = reqwest::Client::new();
    let use_gpt_transcribe_context = is_gpt_transcribe_model(model);
    let language_hints = parse_language_hints(language);
    let keyword_hints = if use_gpt_transcribe_context {
        build_gpt_transcribe_keywords(custom_words)
    } else {
        Vec::new()
    };

    let send_request = |include_extra_params: bool| {
        let wav = wav_bytes.clone();
        let ep = endpoint_url.clone();
        let key = api_key.trim().to_string();
        let m = model.trim().to_string();
        let lang = language.trim().to_string();
        let pr = prompt.trim().to_string();
        let languages = language_hints.clone();
        let keywords = keyword_hints.clone();
        let cl = client.clone();

        async move {
            let file_part = reqwest::multipart::Part::bytes(wav)
                .file_name("recording.wav")
                .mime_str("audio/wav")
                .map_err(|e| format!("Failed to build multipart audio file part: {}", e))?;

            let mut form = reqwest::multipart::Form::new()
                .part("file", file_part)
                .text(
                    "model",
                    if m.is_empty() {
                        "whisper-large-v3".to_string()
                    } else {
                        m
                    },
                )
                .text("response_format", "json");

            if include_extra_params {
                if use_gpt_transcribe_context {
                    // `gpt-transcribe` replaces singular `language` with one or
                    // more repeated `languages[]` multipart fields.
                    for language in languages {
                        form = form.text("languages[]", language);
                    }
                    for keyword in keywords {
                        form = form.text("keywords[]", keyword);
                    }
                } else if !lang.is_empty() && lang != "auto" {
                    let iso_lang = lang
                        .split(&['-', '_', ' '][..])
                        .next()
                        .unwrap_or(&lang)
                        .to_lowercase();
                    form = form.text("language", iso_lang);
                }
                if !pr.is_empty() {
                    form = form.text("prompt", pr);
                }
            }

            let mut request = cl.post(&ep);
            if !key.is_empty() {
                request = request.bearer_auth(key);
            }

            let response = request
                .multipart(form)
                .send()
                .await
                .map_err(|e| format!("Audio API request failed: {}", e))?;

            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|e| format!("Failed to read response body: {}", e))?;

            Ok::<(reqwest::StatusCode, String), String>((status, body))
        }
    };

    // First attempt: with prompt and language parameter if provided
    let (status, body) = send_request(true).await?;

    if status.is_success() {
        if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(text) = json_val.get("text").and_then(|t| t.as_str()) {
                return Ok(text.to_string());
            }
        }
        return Ok(body);
    }

    // Fallback attempt: if API endpoint returned error (e.g. HTTP 500 / 400),
    // retry without prompt/language/keyword parameters for compatibility with
    // third-party OpenAI-style endpoints.
    debug!(
        "Audio API initial attempt returned HTTP {}: {}. Retrying without prompt/language/keyword params...",
        status, body
    );
    let (retry_status, retry_body) = send_request(false).await?;

    if retry_status.is_success() {
        if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&retry_body) {
            if let Some(text) = json_val.get("text").and_then(|t| t.as_str()) {
                return Ok(text.to_string());
            }
        }
        return Ok(retry_body);
    }

    error!(
        "External Audio API returned HTTP status {}: {}",
        retry_status, retry_body
    );
    Err(format!(
        "External Audio API returned error (HTTP {}): {}",
        retry_status, retry_body
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpt_transcribe_language_hints_support_bangla_english_code_switching() {
        assert_eq!(parse_language_hints("bn"), vec!["bn", "en"]);
        assert_eq!(parse_language_hints("bn, en"), vec!["bn", "en"]);
        assert!(parse_language_hints("auto").is_empty());
    }

    #[test]
    fn keywords_merge_custom_words_before_builtin_technical_terms() {
        let custom_words = vec![
            "CartConverta".to_string(),
            "cloudflare".to_string(),
            "bad\nkeyword".to_string(),
        ];

        let keywords = build_gpt_transcribe_keywords(&custom_words);

        assert_eq!(keywords.first().map(String::as_str), Some("CartConverta"));
        assert_eq!(
            keywords
                .iter()
                .filter(|keyword| keyword.eq_ignore_ascii_case("cloudflare"))
                .count(),
            1
        );
        assert!(!keywords.iter().any(|keyword| keyword.contains('\n')));
        assert!(keywords.contains(&"Cloudflare Workers".to_string()));
    }

    #[test]
    fn keyword_context_is_only_enabled_for_gpt_transcribe() {
        assert!(is_gpt_transcribe_model(" gpt-transcribe "));
        assert!(!is_gpt_transcribe_model("gpt-4o-mini-transcribe"));
        assert!(!is_gpt_transcribe_model("whisper-large-v3"));
    }
}
