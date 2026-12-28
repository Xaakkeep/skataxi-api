use chrono::Utc;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::env;
use std::sync::Arc;
use tokio::sync::Mutex;
use web_push::*;

pub async fn send_web_push(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    title: &str,
    body: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let subscription_info = SubscriptionInfo {
        endpoint: endpoint.to_string(),
        keys: SubscriptionKeys {
            p256dh: p256dh.to_string(),
            auth: auth.to_string(),
        },
    };

    // 1. new() НЕ возвращает Result — убираем ?
    let mut builder = WebPushMessageBuilder::new(&subscription_info);

    let payload = serde_json::json!({
        "title": title,
        "body": body,
        "url": "/"
    })
    .to_string();
    builder.set_payload(ContentEncoding::Aes128Gcm, payload.as_bytes());

    let private_key = env::var("VAPID_PRIVATE_KEY")?;
    // 2. URL_SAFE_NO_PAD — из web_push, а не из base64
    let sig = VapidSignatureBuilder::from_base64(
        private_key.as_str(),
        web_push::URL_SAFE_NO_PAD,
        &subscription_info,
    )?
    .build()?;
    builder.set_vapid_signature(sig);

    // 3. В 0.10.4 клиент — IsahcWebPushClient
    let client = IsahcWebPushClient::new()?;
    client.send(builder.build()?).await?;
    Ok(())
}

#[derive(Deserialize, Clone)]
pub struct ServiceAccountKey {
    pub project_id: String,
    pub private_key: String,
    pub client_email: String,
}

#[derive(Serialize)]
struct JwtClaims<'a> {
    iss: &'a str,
    scope: &'a str,
    aud: &'a str,
    exp: i64,
    iat: i64,
}

#[derive(Deserialize)]
struct OAuthTokenResp {
    access_token: String,
    expires_in: i64,
}

pub struct FcmSender {
    key: Option<ServiceAccountKey>,
    http: reqwest::Client,
    cached_token: Mutex<Option<(String, i64)>>,
}

impl FcmSender {
    pub fn from_env() -> Arc<Self> {
        let path = std::env::var("FIREBASE_KEY_PATH")
            .unwrap_or_else(|_| "/app/firebase-key.json".to_string());
        let key = std::fs::read_to_string(&path)
            .ok()
            .and_then(|txt| serde_json::from_str::<ServiceAccountKey>(&txt).ok());

        if key.is_some() {
            tracing::info!("Firebase FCM initialized from {}", path);
        } else {
            tracing::warn!("Firebase key not found at {}, FCM push disabled", path);
        }

        Arc::new(Self {
            key,
            http: reqwest::Client::new(),
            cached_token: Mutex::new(None),
        })
    }

    async fn get_access_token(&self, sa: &ServiceAccountKey) -> Option<String> {
        let now = Utc::now().timestamp();
        {
            let guard = self.cached_token.lock().await;
            if let Some((ref tok, exp)) = *guard {
                if exp - 120 > now {
                    return Some(tok.clone());
                }
            }
        }

        let claims = JwtClaims {
            iss: &sa.client_email,
            scope: "https://www.googleapis.com/auth/firebase.messaging",
            aud: "https://oauth2.googleapis.com/token",
            iat: now,
            exp: now + 3600,
        };

        let enc_key = EncodingKey::from_rsa_pem(sa.private_key.as_bytes()).ok()?;
        let jwt = encode(&Header::new(Algorithm::RS256), &claims, &enc_key).ok()?;

        let resp = self
            .http
            .post("https://oauth2.googleapis.com/token")
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &jwt),
            ])
            .send()
            .await
            .ok()?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            tracing::warn!("FCM OAuth token request failed: {} {}", status, body);
            return None;
        }

        let parsed: OAuthTokenResp = resp.json().await.ok()?;
        let mut guard = self.cached_token.lock().await;
        *guard = Some((parsed.access_token.clone(), now + parsed.expires_in));
        Some(parsed.access_token)
    }

    pub async fn notify_slot_passengers(&self, db: &PgPool, slot_id: i32, title: &str, body: &str) {
        // === 1. Web Push (работает всегда) ===
        let web_subs: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT DISTINCT w.endpoint, w.p256dh, w.auth
         FROM web_push_subscriptions w
         JOIN bookings b ON (
             (w.employee_id IS NOT NULL AND w.employee_id = b.employee_id)
             OR w.device_token = b.device_token
         )
         WHERE b.slot_id = $1",
        )
        .bind(slot_id)
        .fetch_all(db)
        .await
        .unwrap_or_default();

        for (endpoint, p256dh, auth) in web_subs {
            if let Err(e) = send_web_push(&endpoint, &p256dh, &auth, title, body).await {
                let err_str = e.to_string();
                tracing::warn!("web push failed: {}", err_str);
                if err_str.contains("404") || err_str.contains("410") {
                    let _ = sqlx::query("DELETE FROM web_push_subscriptions WHERE endpoint = $1")
                        .bind(&endpoint)
                        .execute(db)
                        .await;
                }
            }
        }

        let Some(ref sa) = self.key else { return };
        let Some(access_token) = self.get_access_token(sa).await else {
            return;
        };

        let tokens: Vec<(String,)> = sqlx::query_as(
            "SELECT DISTINCT f.fcm_token
             FROM fcm_tokens f
             JOIN bookings b ON (
                 (f.employee_id IS NOT NULL AND f.employee_id = b.employee_id)
                 OR f.device_token = b.device_token
             )
             WHERE b.slot_id = $1",
        )
        .bind(slot_id)
        .fetch_all(db)
        .await
        .unwrap_or_default();

        let endpoint = format!(
            "https://fcm.googleapis.com/v1/projects/{}/messages:send",
            sa.project_id
        );

        for (fcm_token,) in tokens {
            let payload = json!({
                "message": {
                    "token": fcm_token,
                    "notification": {
                        "title": title,
                        "body": body
                    },
                    "android": {
                        "priority": "high"
                    }
                }
            });

            let res = self
                .http
                .post(&endpoint)
                .bearer_auth(&access_token)
                .json(&payload)
                .send()
                .await;

            // Удаляем протухшие/удалённые токены
            if let Ok(r) = res {
                let status = r.status();
                if status.as_u16() == 404 || status.as_u16() == 410 {
                    let _ = sqlx::query("DELETE FROM fcm_tokens WHERE fcm_token = $1")
                        .bind(&fcm_token)
                        .execute(db)
                        .await;
                } else if !status.is_success() {
                    let body = r.text().await.unwrap_or_default();
                    tracing::warn!(
                        "FCM send failed for token {}: {} {}",
                        &fcm_token[..fcm_token.len().min(8)],
                        status,
                        body
                    );
                }
            }
        }
    }
}
