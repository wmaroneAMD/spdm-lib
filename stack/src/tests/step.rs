// Copyright 2025
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! `SpdmStack::step` tests: one non-blocking exchange per call, and the
//! session watchdog advancing even when no request is pending.

extern crate std;

use super::*;
use spdm_codec::HeartBeatPeriod;
use std::vec;
use std::vec::Vec;
use zerocopy::IntoBytes;

use crate::test_support as support;
use support::*;

const PERIOD_SECS: u8 = 3;

fn stack() -> SpdmStack<TestPal, 1> {
    SpdmStack::new(TestPal::default())
}

/// Splits a response into its SPDM header and the bytes after it.
fn split(rsp: &[u8]) -> (&SpdmMsgHdrPdu, &[u8]) {
    SpdmMsgHdrPdu::ref_from_prefix(rsp).unwrap()
}

fn queue(stack: &SpdmStack<TestPal, 1>, request: Vec<u8>) {
    *stack.pal.inbox.borrow_mut() = Some(TestIo::message(request));
}

#[test]
fn idle_when_nothing_pending() {
    let mut stack = stack();
    assert_eq!(stack.step(), Ok(Step::Idle));
    assert!(stack.pal.sent.borrow().is_empty());
}

#[test]
fn handles_one_request_and_responds() {
    let mut stack = stack();
    let mut req = SpdmMsgHdrPdu::new(SpdmVersion::V10, ReqRespCode::GET_VERSION)
        .as_bytes()
        .to_vec();
    req.extend_from_slice(&[0, 0]); // param1, param2
    queue(&stack, req);
    assert_eq!(stack.step(), Ok(Step::Handled));

    let sent = stack.pal.sent.borrow();
    let [(kind, rsp)] = sent.as_slice() else {
        panic!("expected one response, got {}", sent.len());
    };
    assert_eq!(*kind, SpdmPalIoKind::Message);
    assert_eq!(split(rsp).0.code, ReqRespCode::VERSION);
    drop(sent);

    // The queue is drained: the next step is idle.
    assert_eq!(stack.step(), Ok(Step::Idle));
}

#[test]
fn malformed_request_is_handled_with_error_pdu() {
    let mut stack = stack();
    // Header shorter than the SPDM common header.
    queue(&stack, vec![SpdmVersion::V10.to_u8()]);
    assert_eq!(stack.step(), Ok(Step::Handled));

    let sent = stack.pal.sent.borrow();
    let [(_, rsp)] = sent.as_slice() else {
        panic!("expected one response, got {}", sent.len());
    };
    let (hdr, body) = split(rsp);
    assert_eq!(hdr.code, ReqRespCode::ERROR);
    assert_eq!(body.first(), Some(&SPDM_INVALID_REQUEST.spec_byte()));
}

#[test]
fn receive_error_propagates() {
    let mut stack = stack();
    stack
        .pal
        .recv_error
        .set(Some(spdm_errors::codes::NOT_IMPLEMENTED));
    assert_eq!(stack.step(), Err(spdm_errors::codes::NOT_IMPLEMENTED));
    assert!(stack.pal.sent.borrow().is_empty());
}

// The watchdog must reclaim a silent session on an idle step, not wait for
// the next inbound request.
#[test]
fn idle_step_expires_overdue_session() {
    let mut stack = stack();
    let (_state, mut sessions, session_id) = established_session(&stack.pal);
    let session = sessions.find_mut(session_id).unwrap();
    session.heartbeat_period = HeartBeatPeriod(PERIOD_SECS);
    session.arm_heartbeat(0);
    let deadline = session.deadline_ms.unwrap();
    stack.sessions = sessions;

    stack.pal.set_now_ms(deadline - 1);
    assert_eq!(stack.step(), Ok(Step::Idle));
    assert!(stack.sessions.find(session_id).is_some());

    stack.pal.set_now_ms(deadline);
    assert_eq!(stack.step(), Ok(Step::Idle));
    assert!(stack.sessions.find(session_id).is_none());
}
