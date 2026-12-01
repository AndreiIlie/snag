use super::NativeFrame;
use ashpd::zbus::{self, Message, connection::Builder};
use std::time::Instant;

const PATH: &str = "/io/github/andreiilie/Snag/WindowBounds";
const INTERFACE: &str = "io.github.andreiilie.Snag.WindowBounds";

pub(super) fn read(deadline: Instant) -> Option<Vec<NativeFrame>> {
    read_from(Builder::session(), deadline)
}

fn read_from(bus: Builder<'_>, deadline: Instant) -> Option<Vec<NativeFrame>> {
    let runtime = zruntime::SharedRuntime::current().ok()?;
    // Include the session bus handshake in the same deadline as the Shell call.
    let query = async {
        let connection = bus.build().await.ok()?;
        let reply = connection
            .call_method(
                Some("org.gnome.Shell"),
                PATH,
                Some(INTERFACE),
                "GetWindowRects",
                &(),
            )
            .await
            .ok()?;
        frames(&reply)
    };
    zbus::block_on(runtime.timeout_at(deadline, query)).ok()?
}

fn frames(reply: &Message) -> Option<Vec<NativeFrame>> {
    let rectangles: Vec<(i32, i32, i32, i32)> = reply.body().deserialize().ok()?;
    rectangles
        .into_iter()
        .enumerate()
        .map(|(stack, (x, y, width, height))| {
            (width > 0 && height > 0).then(|| NativeFrame {
                gap_steps: (0, 0),
                original_center: None,
                x: x.into(),
                y: y.into(),
                width: width.into(),
                height: height.into(),
                stack: stack.into(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_geometry_only_replies_preserve_stack_order() {
        let call = Message::method_call(PATH, "GetWindowRects")
            .build(&())
            .unwrap();
        let reply = Message::method_return(&call.header());
        let rectangles = vec![(-100, 90, 500, 300), (20, -40, 100, 100)];
        let valid = reply.clone().build(&rectangles).unwrap();
        let result = frames(&valid).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(
            (
                result[0].x,
                result[0].y,
                result[0].width,
                result[0].height,
                result[0].stack
            ),
            (-100., 90., 500., 300., 0.into())
        );
        assert_eq!(
            (result[1].x, result[1].y, result[1].stack),
            (20., -40., 1.into())
        );
        let invalid = reply.clone().build(&vec![(20, -40, 100, 0)]).unwrap();
        assert_eq!(frames(&invalid), None);
        let extra_field = reply.build(&vec![(20, -40, 100, 100, "title")]).unwrap();
        assert_eq!(frames(&extra_field), None);
    }

    #[test]
    fn stalled_bus_handshake_leaves_manual_selection_available() {
        use std::{os::unix::net::UnixStream, sync::mpsc, thread, time::Duration};

        let (client, _silent_bus) = UnixStream::pair().unwrap();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_millis(30);
            send.send(read_from(Builder::unix_stream(client), deadline))
                .ok();
        });
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), None);
    }
}
