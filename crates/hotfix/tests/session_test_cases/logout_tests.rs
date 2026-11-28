use crate::common::actions::when;
use crate::common::assertions::{assert_msg_type, then};
use crate::common::fakes::FakeApplication;
use crate::common::setup::{
    LOGOUT_TIMEOUT, given_a_connected_session_with_app, given_an_active_session,
    given_an_active_session_with_app,
};
use hotfix::message::logout::Logout;
use hotfix::session::Status;
use hotfix_message::fix44::MsgType;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Test a successful logout flow where we initiate the logout:
/// 1. Establish an active session
/// 2. We send a logout message
/// 3. Counterparty responds with a logout acknowledgement
/// 4. Verify that the connection is cleanly disconnected
///
/// This test ensures the proper FIX protocol logout sequence where
/// the session initiates the logout.
#[tokio::test]
async fn test_happy_logout_initiated_by_us() {
    let (session, mut counterparty) = given_an_active_session().await;

    // when we send a logout message
    when(&session).requests_disconnect().await;

    // then the counterparty receives a logout message
    then(&mut counterparty)
        .receives(|msg| assert_msg_type(msg, MsgType::Logout))
        .await;

    // and when the counterparty acknowledges the logout
    when(&mut counterparty)
        .sends_message(Logout::default())
        .await;

    // then disconnection occurs
    then(&mut counterparty).gets_disconnected().await;
}

/// Test a successful logout flow where the counterparty initiates the logout:
/// 1. Establish an active session
/// 2. Counterparty sends a logout message
/// 3. Verify that the session responds with a logout acknowledgement
/// 4. Verify that the connection is cleanly disconnected
///
/// This test ensures the proper FIX protocol logout sequence where
/// the session responds to a counterparty-initiated logout.
#[tokio::test]
async fn test_happy_logout_initiated_by_counterparty() {
    let (_session, mut counterparty) = given_an_active_session().await;

    // when the counterparty initiates logout
    when(&mut counterparty)
        .sends_message(Logout::default())
        .await;

    // then our session responds with logout acknowledgement
    then(&mut counterparty)
        .receives(|msg| assert_msg_type(msg, MsgType::Logout))
        .await;

    // then disconnection occurs
    then(&mut counterparty).gets_disconnected().await;
}

/// Test a logout flow where we initiate the logout and the counterparty does not respond:
/// 1. Establish an active session
/// 2. We send a logout message
/// 3. Counterparty does not respond within the logout timeout period
/// 4. Verify that the connection is cleanly disconnected regardless
#[tokio::test(start_paused = true)]
async fn test_logout_timeout_is_handled() {
    let (session, mut counterparty) = given_an_active_session().await;

    // when we send a logout message
    when(&session).requests_disconnect().await;

    // then the counterparty receives a logout message
    then(&mut counterparty)
        .receives(|msg| assert_msg_type(msg, MsgType::Logout))
        .await;

    // when enough time elapses to exceed the allowed logout timeout
    when(Duration::from_secs(LOGOUT_TIMEOUT)).elapses().await;

    // then disconnection occurs
    then(&mut counterparty).gets_disconnected().await;
}

/// Test that the counterparty's Logout Text(58) reaches the application as the logout reason.
#[tokio::test]
async fn test_counterparty_logout_text_reaches_application() {
    let reasons = Arc::new(Mutex::new(Vec::new()));
    let (message_tx, message_rx) = tokio::sync::mpsc::unbounded_channel();
    let app = FakeApplication::builder(message_tx)
        .logout_reasons(reasons.clone())
        .build();
    let (_session, mut counterparty) = given_an_active_session_with_app(app, message_rx).await;

    // when the counterparty logs us out with a reason
    when(&mut counterparty)
        .sends_message(Logout::with_reason("End of day".to_string()))
        .await;

    // then we acknowledge, disconnect and the application receives the counterparty's text
    then(&mut counterparty)
        .receives(|msg| assert_msg_type(msg, MsgType::Logout))
        .await;
    then(&mut counterparty).gets_disconnected().await;
    assert_eq!(*reasons.lock().unwrap(), vec!["End of day".to_string()]);
}

/// Test that a Logout without Text(58) is reported with a generic reason.
#[tokio::test]
async fn test_counterparty_logout_without_text_reports_generic_reason() {
    let reasons = Arc::new(Mutex::new(Vec::new()));
    let (message_tx, message_rx) = tokio::sync::mpsc::unbounded_channel();
    let app = FakeApplication::builder(message_tx)
        .logout_reasons(reasons.clone())
        .build();
    let (_session, mut counterparty) = given_an_active_session_with_app(app, message_rx).await;

    when(&mut counterparty)
        .sends_message(Logout::default())
        .await;

    then(&mut counterparty)
        .receives(|msg| assert_msg_type(msg, MsgType::Logout))
        .await;
    then(&mut counterparty).gets_disconnected().await;
    assert_eq!(
        *reasons.lock().unwrap(),
        vec!["peer has logged us out".to_string()]
    );
}

/// Test that a Logout refusing our Logon reaches the application with its Text(58)
/// before the session disconnects.
#[tokio::test]
async fn test_logout_in_response_to_logon_reaches_application() {
    let reasons = Arc::new(Mutex::new(Vec::new()));
    let (message_tx, message_rx) = tokio::sync::mpsc::unbounded_channel();
    let app = FakeApplication::builder(message_tx)
        .logout_reasons(reasons.clone())
        .build();
    let (mut session, mut counterparty) = given_a_connected_session_with_app(app, message_rx).await;

    then(&mut counterparty)
        .receives(|msg| assert_msg_type(msg, MsgType::Logon))
        .await;
    then(&mut session)
        .status_changes_to(Status::AwaitingLogon)
        .await;

    // the counterparty refuses our Logon
    when(&mut counterparty)
        .sends_message(Logout::with_reason("Invalid credentials".to_string()))
        .await;

    then(&mut counterparty).gets_disconnected().await;
    assert_eq!(
        *reasons.lock().unwrap(),
        vec!["Invalid credentials".to_string()]
    );
}
