use std::time::Duration;

use iced::Subscription;
use iced::futures::{SinkExt, Stream, StreamExt};
use tokio::{sync::mpsc, time};
use zbus::connection::Builder;
use zbus::fdo::{self, RequestNameFlags};
use zbus::message::Header;
use zbus::{Connection, MessageStream, Signature};

const SERVICE: &str = "io.github.rfhold.Tivi";
const PATH: &str = "/io/github/rfhold/Tivi";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(1);

struct Remote(mpsc::Sender<()>);

#[zbus::interface(name = "io.github.rfhold.Tivi")]
impl Remote {
    fn home(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        if header.destination().map(|name| name.as_str()) != Some(SERVICE) {
            return Err(fdo::Error::AccessDenied(format!("Use {SERVICE}")));
        }
        if header.signature() != &Signature::Unit {
            return Err(fdo::Error::InvalidArgs("Home takes no arguments".into()));
        }
        match self.0.try_send(()) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(())) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(())) => {
                Err(fdo::Error::Failed("Tivi is not accepting commands".into()))
            }
        }
    }
}

/// Asks the running Tivi to show Home. False if none is running.
pub(crate) fn show_home() -> bool {
    let call = async {
        let connection = Connection::session().await?;
        connection
            .call_method(Some(SERVICE), PATH, Some(SERVICE), "Home", &())
            .await
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .is_ok_and(|runtime| {
            runtime
                .block_on(async { matches!(time::timeout(CONNECT_TIMEOUT, call).await, Ok(Ok(_))) })
        })
}

pub(crate) fn subscription() -> Subscription<()> {
    Subscription::run(events)
}

fn events() -> impl Stream<Item = ()> {
    iced::stream::channel(1, async |mut output| {
        let (sender, mut commands) = mpsc::channel(1);
        loop {
            if let Ok(Ok(connection)) =
                time::timeout(CONNECT_TIMEOUT, connect(sender.clone())).await
            {
                let mut messages = MessageStream::from(connection);
                loop {
                    tokio::select! {
                        command = commands.recv() => {
                            if command.is_none() || output.send(()).await.is_err() {
                                return;
                            }
                        }
                        message = messages.next() => {
                            if !matches!(message, Some(Ok(_))) {
                                break;
                            }
                        }
                    }
                }
            }
            time::sleep(RETRY).await;
        }
    })
}

async fn connect(sender: mpsc::Sender<()>) -> zbus::Result<Connection> {
    let connection = Builder::session()
        .serve_at(PATH, Remote(sender))
        .build()
        .await?;
    connection
        .request_name_with_flags(SERVICE, RequestNameFlags::DO_NOT_QUEUE)
        .await?;
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "run on an isolated bus with dbus-run-session"]
    async fn home_accepts_no_arguments_and_retries_occupied_name() {
        let run = async {
            let (sender, mut commands) = mpsc::channel(1);
            let first = connect(sender.clone()).await.unwrap();
            assert!(commands.try_recv().is_err());
            assert!(matches!(connect(sender).await, Err(zbus::Error::NameTaken)));
            let caller = Connection::session().await.unwrap();
            assert!(
                caller
                    .call_method(Some(SERVICE), PATH, Some(SERVICE), "Home", &"extra")
                    .await
                    .is_err()
            );
            assert!(
                caller
                    .call_method(first.unique_name(), PATH, Some(SERVICE), "Home", &())
                    .await
                    .is_err()
            );
            assert!(commands.try_recv().is_err());
            for _ in 0..2 {
                let reply = caller
                    .call_method(Some(SERVICE), PATH, Some(SERVICE), "Home", &())
                    .await
                    .unwrap();
                assert_eq!(reply.header().signature(), &Signature::Unit);
            }
            assert_eq!(commands.try_recv(), Ok(()));
            assert!(commands.try_recv().is_err());

            let replacement = tokio::spawn(async { std::pin::pin!(events()).next().await });
            time::sleep(Duration::from_millis(100)).await;
            assert!(!replacement.is_finished());
            first.release_name(SERVICE).await.unwrap();
            loop {
                if caller
                    .call_method(Some(SERVICE), PATH, Some(SERVICE), "Home", &())
                    .await
                    .is_ok()
                {
                    break;
                }
                time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(replacement.await.unwrap(), Some(()));
        };
        time::timeout(Duration::from_secs(5), run).await.unwrap();
    }
}
