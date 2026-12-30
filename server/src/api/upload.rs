use crate::api::context::Context;
use crate::api::doc::UPLOAD_TAG;
use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::config::Action;
use crate::content::upload::{PartName, UploadToken};
use crate::content::{download, upload};
use crate::extract::{Json, JsonOrMultipart};
use serde::{Deserialize, Serialize};
use url::Url;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub fn upload_routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(upload))
}

/// Request body for uploading a temporary file.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct UploadBody {
    /// URL to fetch content from.
    content_url: Url,
}

/// Multipart form for file uploads.
#[allow(dead_code)]
#[derive(ToSchema)]
struct MultipartUpload {
    /// JSON metadata (same structure as JSON request body).
    metadata: UploadBody,
    /// Content file (image, video, etc.).
    #[schema(format = Binary)]
    content: Option<String>,
}

/// Response containing the upload token.
#[derive(Serialize, ToSchema)]
struct UploadResponse {
    /// Token to reference this upload in other requests.
    #[schema(value_type = String)]
    token: UploadToken,
}

async fn upload_from_url(ctx: &Context, body: UploadBody) -> ApiResult<Json<UploadResponse>> {
    let token = download::from_url(ctx, body.content_url).await?;
    Ok(Json(UploadResponse { token }))
}

/// Puts a file in temporary storage and assigns it a token.
///
/// The token can be used in other requests. Files uploaded this way are
/// deleted after a short while so clients shouldn't use it as a free upload
/// service. Note that in this particular API, one can't use token-based uploads.
#[utoipa::path(
    post,
    path = "/uploads",
    tag = UPLOAD_TAG,
    request_body(
        content(
            (UploadBody = "application/json"),
            (MultipartUpload = "multipart/form-data"),
        )
    ),
    responses(
        (status = 200, body = UploadResponse),
        (status = 403, description = "Privileges are too low"),
    ),
)]
async fn upload(ctx: Context, body: JsonOrMultipart<UploadBody>) -> ApiResult<Json<UploadResponse>> {
    ctx.verify_privilege(Action::UploadCreate)?;

    match body {
        JsonOrMultipart::Json(payload) => upload_from_url(&ctx, payload).await,
        JsonOrMultipart::Multipart(payload) => {
            let decoded_body = upload::extract(&ctx, payload, [PartName::Content]).await?;
            if let [Some(token)] = decoded_body.files {
                Ok(Json(UploadResponse { token }))
            } else if let Some(metadata) = decoded_body.metadata {
                let url_upload: UploadBody = serde_json::from_slice(&metadata)?;
                upload_from_url(&ctx, url_upload).await
            } else {
                Err(ApiError::MissingFormData)
            }
        }
    }
}

#[cfg(test)]
mod test {
    use crate::api::error::ApiResult;
    use crate::app::AppState;
    use crate::auth::header;
    use crate::model::enums::UserRank;
    use crate::test::*;
    use crate::{api, config};
    use serial_test::parallel;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    const NUM_PARTS: usize = 4;

    /// Uploads a file in [`NUM_PARTS`] parts, taking longer overall than the request timeout.
    /// Stops sending after `parts_sent` parts and returns the raw response.
    async fn upload_slowly(parts_sent: usize) -> ApiResult<String> {
        const TIMEOUT_SECONDS: u64 = 1;
        const PAUSE: Duration = Duration::from_millis(400);
        const USERNAME: &str = "administrator";

        let mut config = config::test_config(None);
        config.limits.request_timeout_seconds = TIMEOUT_SECONDS;
        let state = AppState {
            config: Arc::new(config),
            ..get_state()
        };

        let (router, _) = api::routes(state).split_for_parts();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, router).await });

        let mut body = b"--boundary\r\nContent-Disposition: form-data; name=\"content\"\r\n\r\n".to_vec();
        body.extend(std::fs::read(media_path("png.png"))?);
        body.extend(b"\r\n--boundary--\r\n");

        let head = format!(
            "POST /uploads HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nAuthorization: {}\r\n\
             Content-Type: multipart/form-data; boundary=boundary\r\nContent-Length: {}\r\n\r\n",
            header::token_credentials_for(USERNAME, &test_token(USERNAME)),
            body.len()
        );

        let mut stream = TcpStream::connect(address).await?;
        stream.write_all(head.as_bytes()).await?;
        for part in body.chunks(body.len().div_ceil(NUM_PARTS)).take(parts_sent) {
            tokio::time::sleep(PAUSE).await;
            stream.write_all(part).await?;
        }

        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        Ok(response)
    }

    #[tokio::test]
    #[parallel]
    async fn slow_upload_succeeds() -> ApiResult<()> {
        let response = upload_slowly(NUM_PARTS).await?;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn stalled_upload_fails() -> ApiResult<()> {
        let response = tokio::time::timeout(Duration::from_secs(30), upload_slowly(NUM_PARTS - 1))
            .await
            .expect("Stalled upload must time out")?;
        assert!(!response.starts_with("HTTP/1.1 200"), "{response}");
        Ok(())
    }

    #[tokio::test]
    #[parallel]
    async fn unauthorized() -> ApiResult<()> {
        const USER: UserRank = UserRank::Regular;
        verify_response_with_user(USER, "POST /uploads", "upload/create_unauthorized").await?;
        verify_response_with_user(USER, "POST /uploads", "upload/download_unauthorized").await
    }
}
