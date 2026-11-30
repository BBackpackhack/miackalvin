//! End-to-end encryption seam.
//!
//! The MLS implementation (`miackalvin-crypto`) plugs in by implementing
//! [`E2ee`] and passing it in [`crate::ClientConfig::e2ee`]. Until then
//! [`NoE2ee`] is used: encrypted messages render as
//! [`crate::store::E2EE_PLACEHOLDER`] and sending to E2EE channels is refused
//! with a clear error.
//!
//! Implementations must be `Send + Sync`; browser implementations holding
//! JS handles can wrap them in `send_wrapper::SendWrapper` (wasm is
//! single-threaded). On wasm the futures need not be `Send`.

use crate::error::{ClientError, Result};
use miackalvin_proto::UserId;
use miackalvin_proto::models::{Channel, E2eeMessageBody, EncryptedPayload, Message, MlsEnvelope};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E2eeStatus {
    /// No E2EE support compiled in / available on this device.
    Unavailable,
    /// Supported, but this device has no registered identity yet.
    NeedsSetup,
    Ready,
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait E2ee: Send + Sync {
    fn status(&self) -> E2eeStatus;

    /// Encrypt a message body for an E2EE channel.
    async fn encrypt(&self, channel: &Channel, body: &E2eeMessageBody) -> Result<EncryptedPayload>;

    /// Decrypt `message.encrypted`.
    async fn decrypt(&self, channel: &Channel, message: &Message) -> Result<E2eeMessageBody>;

    /// MLS handshake / welcome delivered over the gateway (`MLS_MESSAGE`).
    async fn on_mls_message(&self, _envelope: &MlsEnvelope) {}

    /// A user's device list changed (`DEVICE_LIST_UPDATE`).
    async fn on_device_list_update(&self, _user: UserId) {}
}

/// Default implementation: E2EE is not available on this device.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoE2ee;

pub const E2EE_DISABLED: &str = "E2EE is not yet enabled on this device";

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl E2ee for NoE2ee {
    fn status(&self) -> E2eeStatus {
        E2eeStatus::Unavailable
    }

    async fn encrypt(&self, _: &Channel, _: &E2eeMessageBody) -> Result<EncryptedPayload> {
        Err(ClientError::E2ee(E2EE_DISABLED.into()))
    }

    async fn decrypt(&self, _: &Channel, _: &Message) -> Result<E2eeMessageBody> {
        Err(ClientError::E2ee(E2EE_DISABLED.into()))
    }
}
