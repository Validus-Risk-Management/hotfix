use hotfix_message::Part;
use hotfix_store::MessageStore;
use tracing::{debug, enabled, error, info};

use crate::message::generate_message;
use crate::message::parser::RawFixMessage;
use crate::message::sequence_reset::SequenceReset;
use crate::message::{OutboundMessage, is_admin, prepare_message_for_resend};
use crate::session::ctx::SessionCtx;
use crate::session::error::{InternalSendError, SessionOperationError};
use crate::session::get_msg_seq_num;
use crate::transport::writer::WriterRef;
use hotfix_message::session_fields::MSG_TYPE;

pub async fn send_message<A, S: MessageStore>(
    ctx: &mut SessionCtx<A, S>,
    writer: &WriterRef,
    message: impl OutboundMessage,
) -> Result<u64, InternalSendError> {
    let prepared = ctx.prepare_message(message).await?;
    writer.send_raw_message(prepared.raw).await;
    Ok(prepared.seq_num)
}

pub async fn send_sequence_reset<A, S: MessageStore>(
    ctx: &mut SessionCtx<A, S>,
    writer: &WriterRef,
    begin: u64,
    end: u64,
) -> Result<(), SessionOperationError> {
    let sequence_reset = SequenceReset {
        gap_fill: true,
        new_seq_no: end,
    };
    let raw_message = generate_message(
        &ctx.config.begin_string,
        &ctx.config.sender_comp_id,
        &ctx.config.target_comp_id,
        begin,
        sequence_reset,
    )?;

    writer
        .send_raw_message(RawFixMessage::new(raw_message))
        .await;
    debug!(begin, end, "sent reset sequence");

    Ok(())
}

pub async fn resend_messages<A, S: MessageStore>(
    ctx: &mut SessionCtx<A, S>,
    writer: &WriterRef,
    begin: u64,
    end: u64,
) -> Result<(), SessionOperationError> {
    info!(begin, end, "resending messages as requested");
    let messages = ctx.store.get_slice(begin as usize, end as usize).await?;

    let no = messages.len();
    debug!(number_of_messages = no, "number of messages");

    let mut reset_start: Option<u64> = None;
    // the next sequence number the counterparty is owed by this resend
    let mut expected = begin;

    for msg in messages {
        let mut message = ctx
            .message_builder
            .build(msg.as_slice())
            .into_message()
            .ok_or_else(|| {
                SessionOperationError::StoredMessageParse(format!(
                    "failed to build message for raw message: {msg:?}"
                ))
            })?;
        let sequence_number = get_msg_seq_num(&message);
        // numbers the store did not return (never stored, or pruned) are gap-filled
        // like admin messages, so the counterparty is never left waiting for them
        if sequence_number > expected && reset_start.is_none() {
            reset_start = Some(expected);
        }
        expected = sequence_number.saturating_add(1);
        let message_type: String = message
            .header()
            .get::<&str>(MSG_TYPE)
            .map_err(|_| SessionOperationError::MissingField("MSG_TYPE"))?
            .to_string();

        if is_admin(&message_type) {
            if reset_start.is_none() {
                reset_start = Some(sequence_number);
            }
            continue;
        }

        if let Some(begin) = reset_start {
            let end = sequence_number;
            log_skipped_admin_messages(begin, end);
            send_sequence_reset(ctx, writer, begin, end).await?;
            reset_start = None;
        }

        if let Err(e) = prepare_message_for_resend(&mut message) {
            error!(
                error = e,
                "failed to prepare message for resend, sending original"
            );
        }
        writer
            .send_raw_message(RawFixMessage::new(message.encode(&ctx.message_config)?))
            .await;

        if enabled!(tracing::Level::DEBUG)
            && let Ok(m) = String::from_utf8(msg.clone())
        {
            debug!(sequence_number, message = m, "resent message");
        }
    }

    // the final gap fill covers trailing admin messages and any requested numbers the
    // store did not return; its NewSeqNo is the number after the requested range
    let trailing_gap_start = match reset_start {
        Some(start) => Some(start),
        None if expected <= end => Some(expected),
        None => None,
    };
    if let Some(begin) = trailing_gap_start {
        let new_seq_no = end.saturating_add(1);
        log_skipped_admin_messages(begin, new_seq_no);
        send_sequence_reset(ctx, writer, begin, new_seq_no).await?;
    }

    Ok(())
}

fn log_skipped_admin_messages(begin: u64, end: u64) {
    info!(
        begin,
        end, "skipped admin message(s) during resend, requesting reset for these"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::BusinessRejectReason;
    use crate::message::business_reject::BusinessReject;
    use crate::message::heartbeat::Heartbeat;
    use crate::session::test_utils::*;
    use crate::transport::writer::WriterMessage;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn resend_messages_returns_error_for_garbled_stored_message() {
        let mut store = FakeMessageStore::new();
        store.messages = vec![b"not a valid FIX message".to_vec()];
        let mut ctx = create_test_ctx(store);
        let (sender, _receiver) = mpsc::channel(10);
        let writer = WriterRef::new(sender);

        let result = resend_messages(&mut ctx, &writer, 1, 1).await;

        assert!(
            matches!(result, Err(SessionOperationError::StoredMessageParse(_))),
            "expected StoredMessageParse error, got: {result:?}"
        );
    }

    fn stored(seq_num: u64, message: impl OutboundMessage) -> Vec<u8> {
        generate_message("FIX.4.4", "SENDER", "TARGET", seq_num, message).unwrap()
    }

    fn app_message(seq_num: u64) -> Vec<u8> {
        stored(
            seq_num,
            BusinessReject::new("D", BusinessRejectReason::Other),
        )
    }

    /// What the counterparty received: `("4", seq, Some(new_seq_no))` for a gap fill,
    /// `(msg_type, seq, None)` for a resent message.
    fn received(receiver: &mut mpsc::Receiver<WriterMessage>) -> Vec<(String, u64, Option<u64>)> {
        let mut out = vec![];
        while let Ok(WriterMessage::SendMessage(raw)) = receiver.try_recv() {
            let bytes = raw.as_bytes();
            let msg_type = extract_msg_type(bytes).unwrap();
            let seq_num = extract_field(bytes, 34).unwrap().parse().unwrap();
            let new_seq_no = extract_field(bytes, 36).map(|v| v.parse().unwrap());
            out.push((msg_type, seq_num, new_seq_no));
        }
        out
    }

    #[tokio::test]
    async fn resend_gap_fills_numbers_missing_from_the_store() {
        let mut store = FakeMessageStore::new();
        store.messages = vec![app_message(2), app_message(4)];
        store.next_sender_seq = 6;
        let mut ctx = create_test_ctx(store);
        let (writer, mut receiver) = create_writer();

        resend_messages(&mut ctx, &writer, 1, 5).await.unwrap();

        assert_eq!(
            received(&mut receiver),
            vec![
                ("4".to_string(), 1, Some(2)),
                ("j".to_string(), 2, None),
                ("4".to_string(), 3, Some(4)),
                ("j".to_string(), 4, None),
                ("4".to_string(), 5, Some(6)),
            ]
        );
    }

    #[tokio::test]
    async fn resend_trailing_gap_fill_points_past_the_requested_range() {
        let mut store = FakeMessageStore::new();
        store.messages = vec![
            app_message(1),
            stored(2, Heartbeat::default()),
            stored(3, Heartbeat::default()),
        ];
        store.next_sender_seq = 4;
        let mut ctx = create_test_ctx(store);
        let (writer, mut receiver) = create_writer();

        resend_messages(&mut ctx, &writer, 1, 3).await.unwrap();

        assert_eq!(
            received(&mut receiver),
            vec![("j".to_string(), 1, None), ("4".to_string(), 2, Some(4))]
        );
    }

    #[tokio::test]
    async fn resend_with_nothing_stored_gap_fills_the_whole_range() {
        let mut store = FakeMessageStore::new();
        store.next_sender_seq = 4;
        let mut ctx = create_test_ctx(store);
        let (writer, mut receiver) = create_writer();

        resend_messages(&mut ctx, &writer, 1, 3).await.unwrap();

        assert_eq!(received(&mut receiver), vec![("4".to_string(), 1, Some(4))]);
    }
}
