use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use p256::{
    ecdsa::SigningKey,
    elliptic_curve::sec1::ToEncodedPoint,
    pkcs8::{EncodePrivateKey, LineEnding},
};
use rand::rngs::OsRng;

fn main() {
    let signing_key = SigningKey::random(&mut OsRng);

    // Публичный ключ — несжатая точка (65 байт: 0x04 || X || Y)
    let public_key = signing_key.verifying_key().to_encoded_point(false);
    let pub_b64 = URL_SAFE_NO_PAD.encode(public_key.as_bytes());

    // Приватный ключ — в формате, который ждёт web-push (PKCS#8 PEM или raw d)
    let priv_pem = signing_key
        .to_pkcs8_pem(LineEnding::LF)
        .expect("pem")
        .to_string();

    // Для web-push в Rust часто нужен raw 32-байтный скаляр в base64url:
    let priv_raw = URL_SAFE_NO_PAD.encode(signing_key.to_bytes());

    println!("VAPID_PUBLIC_KEY={}", pub_b64);
    println!("VAPID_PRIVATE_KEY_RAW={}", priv_raw);
    println!("VAPID_PRIVATE_KEY_PEM=\n{}", priv_pem);
}