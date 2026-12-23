use std::{fs::File, path::Path};

use reqwest::blocking::{Client, multipart};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShareProvider {
    #[default]
    SelfHosted,
    S3,
    GoogleDrive,
}

impl ShareProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::SelfHosted => "Self-hosted server",
            Self::S3 => "S3-compatible",
            Self::GoogleDrive => "Google Drive",
        }
    }
}

pub enum ShareConfig {
    SelfHosted {
        endpoint: String,
    },
    S3 {
        presigned_url: String,
        public_url: String,
    },
    GoogleDrive {
        access_token: String,
    },
}

impl ShareConfig {
    pub fn validate(&self) -> Result<(), String> {
        let non_empty = |value: &str, name: &str| {
            if value.trim().is_empty() {
                Err(format!("{name} is required."))
            } else {
                Ok(())
            }
        };
        match self {
            Self::SelfHosted { endpoint } => non_empty(endpoint, "Upload endpoint"),
            Self::S3 {
                presigned_url,
                public_url,
            } => {
                non_empty(presigned_url, "Presigned PUT URL")?;
                non_empty(public_url, "Public URL")
            }
            Self::GoogleDrive { access_token } => {
                non_empty(access_token, "Google OAuth access token")
            }
        }
    }
}

pub fn upload(path: &Path, config: &ShareConfig) -> Result<String, String> {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(900))
        .build()
        .map_err(|error| format!("Could not initialize upload client: {error}"))?;

    match config {
        ShareConfig::SelfHosted { endpoint } => upload_self_hosted(&client, path, endpoint),
        ShareConfig::S3 {
            presigned_url,
            public_url,
        } => upload_s3(&client, path, presigned_url, public_url),
        ShareConfig::GoogleDrive { access_token } => {
            upload_google_drive(&client, path, access_token)
        }
    }
}

fn upload_self_hosted(client: &Client, path: &Path, endpoint: &str) -> Result<String, String> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("recording.mp4");
    let file = multipart::Part::file(path)
        .map_err(|error| format!("Could not read recording: {error}"))?
        .file_name(filename.to_owned())
        .mime_str("video/mp4")
        .map_err(|error| format!("Invalid video content type: {error}"))?;
    let response = client
        .post(endpoint)
        .multipart(multipart::Form::new().part("file", file))
        .send()
        .map_err(|error| format!("Upload to self-hosted server failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Upload to self-hosted server failed: {error}"))?;
    let payload: Value = response
        .json()
        .map_err(|error| format!("Server response was not valid JSON: {error}"))?;
    payload
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "Server response must contain a non-empty `url` string.".to_owned())
}

fn upload_s3(
    client: &Client,
    path: &Path,
    presigned_url: &str,
    public_url: &str,
) -> Result<String, String> {
    let file = File::open(path).map_err(|error| format!("Could not open recording: {error}"))?;
    let file_size = std::fs::metadata(path)
        .map_err(|error| format!("Could not inspect recording: {error}"))?
        .len();
    client
        .put(presigned_url)
        .header(reqwest::header::CONTENT_TYPE, "video/mp4")
        .header(reqwest::header::CONTENT_LENGTH, file_size)
        .body(reqwest::blocking::Body::new(file))
        .send()
        .map_err(|error| format!("S3-compatible upload failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("S3-compatible upload failed: {error}"))?;
    Ok(public_url.to_owned())
}

fn upload_google_drive(client: &Client, path: &Path, access_token: &str) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Framer recording");
    let metadata: Value = client
        .post("https://www.googleapis.com/drive/v3/files?fields=id")
        .bearer_auth(access_token)
        .json(&json!({ "name": name, "mimeType": "video/mp4" }))
        .send()
        .map_err(|error| format!("Could not create Google Drive file: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Could not create Google Drive file: {error}"))?
        .json()
        .map_err(|error| format!("Google Drive returned invalid file metadata: {error}"))?;
    let id = metadata
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "Google Drive did not return a file ID.".to_owned())?;

    let file = File::open(path).map_err(|error| format!("Could not open recording: {error}"))?;
    let file_size = std::fs::metadata(path)
        .map_err(|error| format!("Could not inspect recording: {error}"))?
        .len();
    client
        .patch(format!(
            "https://www.googleapis.com/upload/drive/v3/files/{id}?uploadType=media"
        ))
        .bearer_auth(access_token)
        .header(reqwest::header::CONTENT_TYPE, "video/mp4")
        .header(reqwest::header::CONTENT_LENGTH, file_size)
        .body(reqwest::blocking::Body::new(file))
        .send()
        .map_err(|error| format!("Google Drive upload failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Google Drive upload failed: {error}"))?;

    client
        .post(format!(
            "https://www.googleapis.com/drive/v3/files/{id}/permissions"
        ))
        .bearer_auth(access_token)
        .json(&json!({ "type": "anyone", "role": "reader" }))
        .send()
        .map_err(|error| format!("Could not enable link access in Google Drive: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Could not enable link access in Google Drive: {error}"))?;

    Ok(format!("https://drive.google.com/file/d/{id}/view"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_provider_requires_its_connection_details() {
        assert!(
            ShareConfig::SelfHosted {
                endpoint: String::new()
            }
            .validate()
            .is_err()
        );
        assert!(
            ShareConfig::S3 {
                presigned_url: "https://example.test/put".into(),
                public_url: String::new()
            }
            .validate()
            .is_err()
        );
        assert!(
            ShareConfig::GoogleDrive {
                access_token: "   ".into()
            }
            .validate()
            .is_err()
        );
    }
}
