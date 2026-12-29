//! Optional SSE and WebSocket bridges for pub/sub subscriptions.

#[cfg(feature = "bridge-sse")]
pub mod sse_bridge {
    use std::time::Duration;

    use futures_util::stream;
    use keldstone::{Sse, SseEvent};

    use crate::{PubSub, PubSubResult, Subscription};

    /// Convert a subscription into an SSE response.
    pub fn sse_from_subscription(subscription: Subscription) -> Sse {
        let events = stream::unfold(subscription, |mut subscription| async move {
            let message = subscription.recv().await?;
            let event = SseEvent::data(String::from_utf8_lossy(&message.payload).into_owned())
                .event(message.topic);
            Some((Ok::<_, std::io::Error>(event), subscription))
        });
        Sse::new(events).keep_alive(Duration::from_secs(15))
    }

    impl PubSub {
        /// Subscribe to a topic and return a Keldstone SSE response.
        pub async fn sse(&self, topic: &str) -> PubSubResult<Sse> {
            let subscription = self.subscribe(topic).await?;
            Ok(sse_from_subscription(subscription))
        }
    }
}

#[cfg(feature = "bridge-ws")]
pub mod ws_bridge {
    use futures_util::{SinkExt, StreamExt};
    use keldstone::http::StatusCode;
    use keldstone::websocket::{Message as WebSocketMessage, accept};
    use keldstone::{IntoResponse, ProblemDetails, RawRequest, Response};

    use crate::PubSub;

    /// Upgrade a WebSocket request and forward pub/sub messages for `topic`.
    ///
    /// `authorize` is always required; applications should check their own
    /// session/guard policy and return `false` for unauthorized upgrades.
    pub async fn websocket_bridge<F>(
        pubsub: &PubSub,
        topic: &str,
        request: &RawRequest,
        authorize: F,
    ) -> Response
    where
        F: FnOnce(&RawRequest) -> bool,
    {
        if !authorize(request) {
            return ProblemDetails::new(StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
        let subscription = match pubsub.subscribe(topic).await {
            Ok(subscription) => subscription,
            Err(_) => {
                return ProblemDetails::new(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable")
                    .into_response();
            }
        };
        match accept(request, move |mut socket| async move {
            let mut subscription = subscription;
            loop {
                tokio::select! {
                    message = subscription.recv() => {
                        let Some(message) = message else { break };
                        let text = String::from_utf8_lossy(&message.payload).into_owned();
                        if socket.send(WebSocketMessage::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    incoming = socket.next() => {
                        match incoming {
                            Some(Ok(WebSocketMessage::Ping(payload))) => {
                                if socket.send(WebSocketMessage::Pong(payload)).await.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(WebSocketMessage::Close(_))) | None | Some(Err(_)) => break,
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }
        }) {
            Ok(response) => response,
            Err(_) => ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request").into_response(),
        }
    }
}

#[cfg(all(test, feature = "bridge-sse"))]
mod sse_tests {
    use keldstone::testing::TestClient;

    #[test]
    fn sse_bridge_emits_topic_and_payload() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let mut app = keldstone::App::new(());
            app.get("/events")
                .handle_raw(|_ctx: keldstone::RawCtx<()>| async move {
                    let pubsub = crate::PubSub::local();
                    let sse = pubsub.sse("room").await.expect("subscribe");
                    pubsub.publish("room", "hello").await.expect("publish");
                    drop(pubsub);
                    sse
                })
                .expect("route");
            let client = TestClient::new(app);
            let response = client.get("/events").send().await.expect("request");
            assert_eq!(response.status(), 200);
            let text = response.text().expect("text");
            assert!(text.contains("event: room"), "{text}");
            assert!(text.contains("data: hello"), "{text}");
        });
    }
}
