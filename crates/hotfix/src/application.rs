use crate::message::OutboundMessage;
use crate::session::Status;
use hotfix_message::message::Message;

#[async_trait::async_trait]
/// The application users of HotFIX can implement to hook into the engine.
pub trait Application: Send + Sync + 'static {
    type Outbound: OutboundMessage;

    /// Called when a message is sent to the engine to be sent to the counterparty.
    ///
    /// This is invoked before the raw message is persisted in the message store.
    async fn on_outbound_message(&self, msg: &Self::Outbound) -> OutboundDecision;
    /// Called when a message is received from the counterparty.
    ///
    /// This is invoked after the message is verified by the session layer.
    async fn on_inbound_message(&self, msg: &Message) -> InboundDecision;
    /// Called when the session is logged out.
    async fn on_logout(&mut self, reason: &str);
    /// Called when the session is logged on.
    async fn on_logon(&mut self);
    /// Called when the session state changes.
    ///
    /// This is invoked after every state transition, providing the previous
    /// and new status. The default implementation does nothing.
    async fn on_state_change(&self, from: &Status, to: &Status);

    /// Called for every outbound Logon before it is encoded, persisted and sent.
    ///
    /// By the time this runs, the standard header fields (MsgSeqNum(34), SenderCompID(49),
    /// SendingTime(52), TargetCompID(56)) and the Logon's own fields are set, so a
    /// counterparty that authenticates in the Logon can be served here: for example by
    /// adding Username(553) and Password(554), or a signature over the header fields in
    /// RawDataLength(95)/RawData(96).
    ///
    /// Returning an error refuses the Logon: nothing is persisted or sent, so a Logon that
    /// cannot be authenticated is never sent without its credentials. The session then
    /// behaves as if the counterparty never answered (logon timeout, then reconnect).
    ///
    /// The default implementation leaves the Logon unchanged.
    fn decorate_logon(&self, _logon: &mut Message) -> Result<(), LogonDecorationError> {
        Ok(())
    }
}

/// The application refused to decorate an outbound Logon, so it was not sent.
#[derive(Debug, thiserror::Error)]
#[error("logon refused by the application: {0}")]
pub struct LogonDecorationError(pub String);

/// Standard FIX Business Reject Reason values (tag 380).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum BusinessRejectReason {
    Other = 0,
    UnknownId = 1,
    UnknownSecurity = 2,
    UnsupportedMessageType = 3,
    ApplicationNotAvailable = 4,
    ConditionallyRequiredFieldMissing = 5,
    NotAuthorized = 6,
    DeliverToFirmNotAvailable = 7,
}

pub enum InboundDecision {
    Accept,
    Reject {
        reason: BusinessRejectReason,
        text: Option<String>,
    },
    TerminateSession,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboundDecision {
    Send,
    Drop,
    TerminateSession,
}
