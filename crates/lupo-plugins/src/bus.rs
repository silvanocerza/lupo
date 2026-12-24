//! The event bus.
//!
//! Handlers subscribe and run in subscription order. Each handler receives a
//! mutable [`Event`], so mutations and transformations compose (a later handler
//! sees an earlier handler's changes). A handler may return a [`Decision`] to
//! gate the operation; a non-[`Continue`](Decision::Continue) decision stops
//! dispatch and becomes the bus's result.
//!
//! Handlers may narrow the events they receive with [`EventHandler::accepts`],
//! which keeps a custom-event handler from being invoked for every lifecycle
//! event.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::event::{CustomEvent, Event, EventError};

/// What a handler decided about an event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "camelCase")]
pub enum Decision {
    /// No opinion; dispatch continues.
    Continue,
    /// The operation needs user approval with a reason.
    Ask { reason: String },
    /// Block the operation with a reason.
    Block { reason: String },
    /// Cancel the operation with a reason.
    Cancel { reason: String },
}

impl Decision {
    /// Whether this decision stops dispatch.
    pub fn is_stop(&self) -> bool {
        !matches!(self, Decision::Continue)
    }
}

/// A subscriber to lifecycle events.
#[async_trait::async_trait]
pub trait EventHandler: Send + Sync {
    /// Whether this handler wants to receive `event`. Defaults to every event.
    fn accepts(&self, _event: &Event) -> bool {
        true
    }

    /// Handle an event, optionally mutating it and/or returning a decision.
    async fn handle(&self, event: &mut Event) -> Decision;
}

/// Dispatches events to subscribed handlers in order.
#[derive(Default)]
pub struct EventBus {
    handlers: Vec<Arc<dyn EventHandler>>,
}

impl EventBus {
    /// An empty bus.
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribe a handler; handlers run in subscription order.
    pub fn subscribe(&mut self, handler: Arc<dyn EventHandler>) {
        self.handlers.push(handler);
    }

    /// The number of subscribed handlers.
    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    /// Whether no handlers are subscribed.
    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }

    /// Dispatch `event` to every handler that accepts it, until one stops
    /// dispatch.
    pub async fn dispatch(&self, event: &mut Event) -> Decision {
        for handler in &self.handlers {
            if !handler.accepts(event) {
                continue;
            }
            let decision = handler.handle(event).await;
            if decision.is_stop() {
                return decision;
            }
        }
        Decision::Continue
    }

    /// Dispatch a plugin-defined [`CustomEvent`] by name.
    ///
    /// The name must be namespaced as `<namespace>:<event>`.
    pub async fn emit_custom(
        &self,
        name: impl Into<String>,
        payload: Value,
    ) -> Result<Decision, EventError> {
        let mut event = Event::Custom(CustomEvent::new(name, payload)?);
        Ok(self.dispatch(&mut event).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, UserPromptSubmit};
    use std::sync::Mutex;

    /// Appends `suffix` to a prompt, then continues.
    struct Appender(&'static str);

    #[async_trait::async_trait]
    impl EventHandler for Appender {
        async fn handle(&self, event: &mut Event) -> Decision {
            if let Event::UserPromptSubmit(prompt) = event {
                prompt.text.push_str(self.0);
            }
            Decision::Continue
        }
    }

    /// Blocks everything.
    struct Blocker;

    #[async_trait::async_trait]
    impl EventHandler for Blocker {
        async fn handle(&self, _event: &mut Event) -> Decision {
            Decision::Block {
                reason: "blocked".into(),
            }
        }
    }

    /// Records the names of the events it accepts.
    struct Recorder {
        name: &'static str,
        seen: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl EventHandler for Recorder {
        fn accepts(&self, event: &Event) -> bool {
            event.name() == self.name
        }

        async fn handle(&self, event: &mut Event) -> Decision {
            self.seen.lock().unwrap().push(event.name().to_string());
            Decision::Continue
        }
    }

    fn prompt(text: &str) -> Event {
        Event::UserPromptSubmit(UserPromptSubmit { text: text.into() })
    }

    #[tokio::test]
    async fn mutations_chain_in_subscription_order() {
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(Appender(" world")));
        bus.subscribe(Arc::new(Appender("!")));

        let mut event = prompt("hello");
        let decision = bus.dispatch(&mut event).await;

        assert_eq!(decision, Decision::Continue);
        let Event::UserPromptSubmit(prompt) = event else {
            panic!("unexpected event")
        };
        assert_eq!(prompt.text, "hello world!");
    }

    #[tokio::test]
    async fn a_blocking_handler_stops_dispatch() {
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(Blocker));
        bus.subscribe(Arc::new(Appender(" never")));

        let mut event = prompt("hello");
        let decision = bus.dispatch(&mut event).await;

        assert!(matches!(decision, Decision::Block { .. }));
        let Event::UserPromptSubmit(prompt) = event else {
            panic!("unexpected event")
        };
        assert_eq!(prompt.text, "hello");
    }

    #[tokio::test]
    async fn accepts_filters_delivery() {
        let recorder = Arc::new(Recorder {
            name: "custom:thing",
            seen: Mutex::new(Vec::new()),
        });
        let mut bus = EventBus::new();
        bus.subscribe(recorder.clone());

        bus.dispatch(&mut prompt("ignored")).await;
        assert!(recorder.seen.lock().unwrap().is_empty());

        bus.emit_custom("custom:thing", serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(*recorder.seen.lock().unwrap(), ["custom:thing"]);
    }

    #[tokio::test]
    async fn emit_custom_rejects_unnamespaced_names() {
        let bus = EventBus::new();
        let err = bus
            .emit_custom("oops", serde_json::json!(null))
            .await
            .unwrap_err();
        assert!(matches!(err, EventError::InvalidCustomName(_)));
    }

    #[test]
    fn empty_bus_has_no_handlers() {
        let bus = EventBus::new();
        assert!(bus.is_empty());
        assert_eq!(bus.len(), 0);
    }
}
