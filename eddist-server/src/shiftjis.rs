use std::collections::HashMap;

use axum::{
    http::{HeaderMap, HeaderName, HeaderValue},
    response::{IntoResponse, Response},
};
use axum_extra::extract::{CookieJar, cookie::Cookie};
use eddist_core::domain::sjis_str::SJisStr;
use hyper::StatusCode;

/// Character encoding of an `application/x-www-form-urlencoded` request body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormCharset {
    ShiftJis,
    Utf8,
}

impl FormCharset {
    /// UTF-8 only when the client says so with `charset=` in `Content-Type`;
    /// anything else stays Shift_JIS, since dedicated browsers send no charset.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let Some(content_type) = headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
        else {
            return Self::ShiftJis;
        };

        let is_utf8 = content_type
            .split(';')
            .skip(1)
            .filter_map(|param| param.split_once('='))
            .filter(|(key, _)| key.trim().eq_ignore_ascii_case("charset"))
            .any(|(_, value)| {
                encoding_rs::Encoding::for_label(value.trim().trim_matches('"').as_bytes())
                    == Some(encoding_rs::UTF_8)
            });

        if is_utf8 { Self::Utf8 } else { Self::ShiftJis }
    }

    fn decode(self, bytes: &[u8]) -> Result<String, ()> {
        match self {
            Self::ShiftJis => Ok(encoding_rs::SHIFT_JIS.decode(bytes).0.into_owned()),
            Self::Utf8 => {
                let text = encoding_rs::UTF_8
                    .decode_without_bom_handling_and_without_replacement(bytes)
                    .ok_or(())?;
                // Posts are stored and served as Shift_JIS, so give UTF-8 input the same
                // text a Shift_JIS client would send: unmappable characters become
                // numeric character references (`&#N;`) and length checks see them.
                let sjis = encoding_rs::SHIFT_JIS.encode(&text).0;
                Ok(encoding_rs::SHIFT_JIS.decode(&sjis).0.into_owned())
            }
        }
    }
}

pub fn decode_url_encoded_form(
    data: &str,
    charset: FormCharset,
) -> Result<HashMap<&str, String>, ()> {
    fn ascii_hex_digit_to_byte(value: u8) -> Result<u8, ()> {
        if value.is_ascii_hexdigit() {
            if value.is_ascii_digit() {
                // U+0030 '0' - U+0039 '9',
                Ok(value - 0x30)
            } else if value.is_ascii_uppercase() {
                // U+0041 'A' - U+0046 'F',
                Ok(value - 0x41 + 0xa)
            } else if value.is_ascii_lowercase() {
                // U+0061 'a' - U+0066 'f',
                Ok(value - 0x61 + 0xa)
            } else {
                Err(())
            }
        } else {
            Err(())
        }
    }

    data.split('&')
        .map(|x| {
            let split = x.split('=').collect::<Vec<_>>();
            if split.len() != 2 {
                return std::result::Result::Err(());
            }
            let (key, value) = (split[0], split[1]);
            let bytes = value.as_bytes();
            let len = bytes.len();
            let mut i = 0;
            let mut result = Vec::new();
            while i < len {
                let item = bytes[i];
                if item == 0x25 {
                    // Look up the next two bytes from 0x25
                    if let Some([next1, next2]) = bytes.get(i + 1..i + 3) {
                        let first_byte = ascii_hex_digit_to_byte(*next1)?;
                        let second_byte = ascii_hex_digit_to_byte(*next2)?;
                        let code = first_byte * 0x10_u8 + second_byte;
                        result.push(code);
                    }
                    i += 2;
                } else if item == 0x2b {
                    result.push(0x20);
                } else {
                    result.push(bytes[i]);
                }
                i += 1;
            }
            Ok((key, charset.decode(&result)?))
        })
        .collect::<Result<HashMap<_, _>, ()>>()
}

pub struct SJisResponse(Response);

impl From<SJisStr> for SJisResponse {
    fn from(value: SJisStr) -> Self {
        SJisResponse(Response::new(value.get_inner().into()))
    }
}

impl IntoResponse for SJisResponse {
    fn into_response(self) -> Response {
        self.0
    }
}

pub struct SJisResponseBuilder {
    body: SJisStr,
    s_max_age: usize,
    max_age: Option<usize>,
    content_type: SjisContentType,
    status_code: StatusCode,
    cookies: CookieJar,
    headers: Vec<(String, String)>,
    etag: Option<String>,
}

pub enum SjisContentType {
    TextPlain,
    TextHtml,
}

impl SJisResponseBuilder {
    pub fn new(sjis_str: SJisStr) -> Self {
        SJisResponseBuilder {
            body: sjis_str,
            s_max_age: 0,
            max_age: None,
            content_type: SjisContentType::TextPlain,
            status_code: StatusCode::OK,
            cookies: CookieJar::new(),
            headers: Vec::new(),
            etag: None,
        }
    }

    pub fn with_etag(self, etag: Option<String>) -> Self {
        Self { etag, ..self }
    }

    pub fn server_ttl(self, max_age: usize) -> Self {
        Self {
            s_max_age: max_age,
            ..self
        }
    }

    pub fn client_ttl(self, max_age: usize) -> Self {
        Self {
            max_age: Some(max_age),
            ..self
        }
    }

    pub fn content_type(self, content_type: SjisContentType) -> Self {
        Self {
            content_type,
            ..self
        }
    }

    pub fn status_code(self, status_code: StatusCode) -> Self {
        Self {
            status_code,
            ..self
        }
    }

    pub fn add_set_cookie(self, key: String, value: String, max_age: time::Duration) -> Self {
        let mut cookie = Cookie::new(key, value);
        cookie.set_http_only(true);
        cookie.set_max_age(max_age);
        cookie.set_path("/");
        let cookies = self.cookies.add(cookie);
        Self { cookies, ..self }
    }

    pub fn add_header(self, key: String, value: String) -> Self {
        let mut headers = self.headers;
        headers.push((key, value));
        Self { headers, ..self }
    }

    pub fn build(self) -> SJisResponse {
        let body_bytes = self.body.get_inner();

        let cache_control_value = if let Some(max_age) = self.max_age {
            format!("max-age={},s-maxage={}", max_age, self.s_max_age)
        } else {
            format!("s-maxage={}", self.s_max_age)
        };

        // Use pre-computed ETag only for full (non-partial) responses.
        let etag = self.etag.filter(|_| self.status_code == StatusCode::OK);

        let mut resp = Response::new(body_bytes.into());
        let headers = resp.headers_mut();
        headers.clear();

        headers.append(
            "Cache-Control",
            HeaderValue::from_str(&cache_control_value).unwrap(),
        );

        if let Some(ref etag_val) = etag {
            headers.append("ETag", HeaderValue::from_str(etag_val).unwrap());
        }

        headers.append(
            "Content-Type",
            HeaderValue::from_str(match self.content_type {
                SjisContentType::TextPlain => "text/plain; charset=Shift_JIS;",
                SjisContentType::TextHtml => "text/html; charset=Shift_JIS;",
            })
            .unwrap(),
        );
        for cookie in self.cookies.iter() {
            headers.append(
                "Set-Cookie",
                HeaderValue::from_str(&cookie.to_string()).unwrap(),
            );
        }

        for (key, value) in self.headers {
            if let Ok(header_name) = HeaderName::try_from(key)
                && let Ok(header_value) = HeaderValue::from_str(&value)
            {
                headers.append(header_name, header_value);
            }
        }

        *resp.status_mut() = self.status_code;

        SJisResponse(resp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers_with_content_type(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_str(value).unwrap(),
        );
        headers
    }

    #[test]
    fn charset_defaults_to_shift_jis() {
        assert_eq!(
            FormCharset::from_headers(&HeaderMap::new()),
            FormCharset::ShiftJis
        );
        assert_eq!(
            FormCharset::from_headers(&headers_with_content_type(
                "application/x-www-form-urlencoded"
            )),
            FormCharset::ShiftJis
        );
        assert_eq!(
            FormCharset::from_headers(&headers_with_content_type(
                "application/x-www-form-urlencoded; charset=Shift_JIS"
            )),
            FormCharset::ShiftJis
        );
    }

    #[test]
    fn charset_detects_utf8_label() {
        for value in [
            "application/x-www-form-urlencoded; charset=UTF-8",
            "application/x-www-form-urlencoded;charset=utf8",
            "application/x-www-form-urlencoded; Charset=\"utf-8\"",
        ] {
            assert_eq!(
                FormCharset::from_headers(&headers_with_content_type(value)),
                FormCharset::Utf8,
                "{value}"
            );
        }
    }

    #[test]
    fn decodes_shift_jis_form() {
        // "書き込む" in Shift_JIS
        let form = decode_url_encoded_form(
            "submit=%8F%91%82%AB%8D%9E%82%DE&bbs=news",
            FormCharset::ShiftJis,
        )
        .unwrap();
        assert_eq!(form["submit"], "書き込む");
        assert_eq!(form["bbs"], "news");
    }

    #[test]
    fn decodes_utf8_form() {
        // "書き込む" and "a b" in UTF-8
        let form = decode_url_encoded_form(
            "submit=%E6%9B%B8%E3%81%8D%E8%BE%BC%E3%82%80&FROM=a+b",
            FormCharset::Utf8,
        )
        .unwrap();
        assert_eq!(form["submit"], "書き込む");
        assert_eq!(form["FROM"], "a b");
    }

    #[test]
    fn utf8_unmappable_chars_become_numeric_refs() {
        // "あ😀" in UTF-8
        let form =
            decode_url_encoded_form("MESSAGE=%E3%81%82%F0%9F%98%80", FormCharset::Utf8).unwrap();
        assert_eq!(form["MESSAGE"], "あ&#128512;");
    }

    #[test]
    fn rejects_invalid_utf8() {
        // Shift_JIS bytes sent as UTF-8
        assert!(decode_url_encoded_form("submit=%8F%91%82%AB", FormCharset::Utf8).is_err());
    }
}
