//! Only the dedicated control endpoint can supply an offer. A failed stop is
//! never sent a second time, even when the response is lost.
use super::{
    control::{self, Outcome, Request, Response},
    service::{Capture, Failure, State, Welcome},
};
use std::{path::Path, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub fn query(request: Request) -> Result<Response<Welcome>, Failure> {
    let expected = control::own_image()?.with_file_name("zapret2-svc.exe");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(exchange(control::NAME, &expected, request))
}

pub async fn exchange(
    name: &str,
    expected: &Path,
    request: Request,
) -> Result<Response<Welcome>, Failure> {
    let wait = match request {
        Request::Inspect {} => 2,
        Request::Stop { .. } => 8,
    };
    tokio::time::timeout(Duration::from_secs(wait), async {
        // A previous reader may have just closed. Retry only the open, never
        // the request, and never switch to the legacy or status endpoint.
        let mut attempts = 0;
        let mut pipe = loop {
            match control::connect(name, expected) {
                Err(e) if matches!(e.raw_os_error(), Some(2 | 231)) && attempts < 5 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                result => break result?,
            }
        };
        let mut bytes = serde_json::to_vec(&request).map_err(|_| Failure::Protocol)?;
        bytes.push(b'\n');
        pipe.write_all(&bytes).await?;
        let mut frame = Vec::new();
        BufReader::new(pipe.take(64 * 1024))
            .read_until(b'\n', &mut frame)
            .await?;
        if !frame.ends_with(b"\n") {
            return Err(Failure::Protocol);
        }
        let reply = serde_json::from_slice(&frame).map_err(|_| Failure::Protocol)?;
        validate(request, reply)
    })
    .await
    .map_err(|_| Failure::Timeout)?
}

fn validate(request: Request, mut reply: Response<Welcome>) -> Result<Response<Welcome>, Failure> {
    reply.snapshot = reply.snapshot.validate()?;
    let status = &reply.snapshot.status;
    match (request, &reply.outcome, reply.ticket) {
        (Request::Inspect {}, Outcome::Snapshot, None) => (),
        (Request::Inspect {}, Outcome::Snapshot, Some(_))
            if matches!(status.state, State::Running)
                && !status.active_custom_args
                && matches!(
                    status.capture_state,
                    Some(Capture::Ready | Capture::Pending)
                )
                && status.active_strategy.as_ref().is_some_and(|s| {
                    !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
                }) => {}
        (Request::Stop { .. }, Outcome::Changed | Outcome::Failed, None) => (),
        (Request::Stop { .. }, Outcome::Stopped, None)
            if matches!(status.state, State::Stopped) => {}
        _ => return Err(Failure::Protocol),
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Response<Welcome> {
        Response {
            outcome: Outcome::Snapshot,
            ticket: Some([5; 16]),
            snapshot: serde_json::from_str(include_str!("../fixtures/status-v1.json")).unwrap(),
        }
    }

    #[test]
    fn inconsistent_offers_are_rejected() {
        let inspect = || Request::Inspect {};
        assert!(validate(inspect(), sample()).is_ok());
        for state in [
            State::Stopped,
            State::Starting,
            State::Stopping,
            State::Error,
        ] {
            let mut r = sample();
            r.snapshot.status.state = state;
            assert!(validate(inspect(), r).is_err());
        }
        let mut r = sample();
        r.snapshot.status.active_custom_args = true;
        assert!(validate(inspect(), r).is_err());
        for capture in [Some(Capture::Unknown), Some(Capture::Exited), None] {
            let mut r = sample();
            r.snapshot.status.capture_state = capture;
            assert!(validate(inspect(), r).is_err());
        }
    }

    #[test]
    fn stop_must_return_a_new_result_without_a_ticket() {
        let stop = || Request::Stop { ticket: [5; 16] };
        assert!(validate(stop(), sample()).is_err());
        let mut r = sample();
        r.outcome = Outcome::Stopped;
        r.ticket = None;
        assert!(validate(stop(), r).is_err());
        let mut r = sample();
        r.outcome = Outcome::Changed;
        assert!(validate(stop(), r).is_err());
    }
}
