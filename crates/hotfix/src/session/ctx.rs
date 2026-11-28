use hotfix_message::MessageBuilder;
use hotfix_message::message::Config as MessageConfig;
use hotfix_store::MessageStore;

use crate::Application;
use crate::config::SessionConfig;
use crate::message::OutboundMessage;
use crate::message::parser::RawFixMessage;
use crate::message::{build_message, generate_message};
use crate::session::error::InternalSendError;
use crate::session::state::SessionState;
use crate::store::StoreError;
use hotfix_message::message::Message;

pub(crate) enum TransitionResult {
    Stay,
    TransitionTo(SessionState),
}

/// The result of the pre-processing step for an inbound message.
///
/// Before verification and dispatch, the current state gets a chance to
/// decide whether a message should be processed, queued, or rejected.
#[allow(clippy::large_enum_variant)]
pub(crate) enum PreProcessDecision {
    /// Continue processing this message through verification and dispatch.
    Accept(Message),
    /// The message has been queued for later processing (e.g. AwaitingResend backlog).
    Queued,
    /// The message is not acceptable in this state — disconnect the writer.
    Disconnect,
}

/// The result of verifying an inbound message via a state variant's
/// `handle_verification_issue` method.
pub(crate) enum VerificationResult {
    /// Verification passed — the caller should proceed with handler logic.
    Passed,
    /// A verification issue was detected and handled. The caller should apply
    /// the transition and skip further processing of this message.
    Issue(TransitionResult),
}

pub(crate) struct SessionCtx<A, S> {
    pub config: SessionConfig,
    pub store: S,
    pub application: A,
    pub message_builder: MessageBuilder,
    pub message_config: MessageConfig,
}

pub(crate) struct PreparedMessage {
    pub seq_num: u64,
    pub raw: RawFixMessage,
}

impl<A: Application, S: MessageStore> SessionCtx<A, S> {
    /// Prepares an outbound Logon, giving the application a chance to decorate it
    /// (see [`Application::decorate_logon`]) before it is encoded and persisted.
    pub async fn prepare_logon(
        &mut self,
        message: impl OutboundMessage,
    ) -> Result<PreparedMessage, InternalSendError> {
        let seq_num = self.store.next_sender_seq_number();
        let mut logon = build_message(
            &self.config.begin_string,
            &self.config.sender_comp_id,
            &self.config.target_comp_id,
            seq_num,
            message,
        );
        self.application
            .decorate_logon(&mut logon)
            .map_err(InternalSendError::LogonRefused)?;
        let msg = logon.encode(&MessageConfig::default()).map_err(|e| {
            InternalSendError::Persist(StoreError::PersistMessage {
                sequence_number: seq_num,
                source: e.into(),
            })
        })?;

        self.persist_prepared(seq_num, msg).await
    }
}

impl<A, S: MessageStore> SessionCtx<A, S> {
    pub async fn prepare_message(
        &mut self,
        message: impl OutboundMessage,
    ) -> Result<PreparedMessage, InternalSendError> {
        let seq_num = self.store.next_sender_seq_number();
        let msg = generate_message(
            &self.config.begin_string,
            &self.config.sender_comp_id,
            &self.config.target_comp_id,
            seq_num,
            message,
        )
        .map_err(|e| {
            InternalSendError::Persist(StoreError::PersistMessage {
                sequence_number: seq_num,
                source: e.into(),
            })
        })?;

        self.persist_prepared(seq_num, msg).await
    }

    async fn persist_prepared(
        &mut self,
        seq_num: u64,
        msg: Vec<u8>,
    ) -> Result<PreparedMessage, InternalSendError> {
        self.store
            .increment_sender_seq_number()
            .await
            .map_err(InternalSendError::SequenceNumber)?;

        self.store
            .add(seq_num, &msg)
            .await
            .map_err(InternalSendError::Persist)?;

        Ok(PreparedMessage {
            seq_num,
            raw: RawFixMessage::new(msg),
        })
    }
}
