use crate::{Event, Message, Request, VERSION, valid_body};
use serde::Serialize;
use uuid::Uuid;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[derive(Default, Serialize)]
struct View {
    channel: String,
    messages: Vec<Message>,
    ready: bool,
    sending: bool,
    error: String,
    fatal: bool,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Client {
    ticket: String,
    cursor: i64,
    pending: Option<Request>,
    reconnect: bool,
    view: View,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Client {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(ticket: String) -> Self {
        Self {
            ticket,
            cursor: 0,
            pending: None,
            reconnect: false,
            view: View::default(),
        }
    }

    pub fn set_ticket(&mut self, ticket: String) {
        self.ticket = ticket;
    }

    pub fn open(&self) -> String {
        encode(&Request::Open {
            version: VERSION,
            token: self.ticket.clone(),
            after: self.cursor,
        })
    }

    pub fn disconnected(&mut self) {
        self.view.ready = false;
    }

    pub fn send(&mut self, request_id: &str, body: String) -> Option<String> {
        if !self.view.ready || self.pending.is_some() {
            return None;
        }
        if !valid_body(&body) {
            self.view.error = "Enter a message between 1 and 4096 UTF-8 bytes.".into();
            return None;
        }
        let Ok(request_id) = Uuid::parse_str(request_id) else {
            self.view.error = "Invalid request ID.".into();
            return None;
        };
        let request = Request::Send { request_id, body };
        let frame = encode(&request);
        self.pending = Some(request);
        self.view.sending = true;
        self.view.error.clear();
        Some(frame)
    }

    pub fn receive(&mut self, frame: &str) -> Option<String> {
        match serde_json::from_str(frame) {
            Ok(Event::Ready { channel }) => {
                self.view.channel = channel;
                self.view.ready = true;
                self.view.error.clear();
                return self.pending.as_ref().map(encode);
            }
            Ok(Event::Messages { messages }) => {
                for message in messages {
                    if message.sequence <= self.cursor {
                        continue;
                    }
                    if self.cursor.checked_add(1) != Some(message.sequence) {
                        self.view.error = "Message history has a gap. Reconnecting.".into();
                        self.view.ready = false;
                        self.reconnect = true;
                        return None;
                    }
                    self.cursor = message.sequence;
                    self.view.messages.push(message);
                }
            }
            Ok(Event::Ack { request_id }) => self.finish(request_id, String::new()),
            Ok(Event::Rejected { request_id, reason }) => self.finish(request_id, reason),
            Ok(Event::Error { reason }) => {
                self.view.ready = false;
                self.view.error = reason;
                self.view.fatal = true;
            }
            Err(_) => self.view.error = "Invalid server response.".into(),
        }
        None
    }

    pub fn view(&self) -> String {
        serde_json::to_string(&self.view).expect("view fields serialize to JSON")
    }

    pub fn take_reconnect(&mut self) -> bool {
        std::mem::take(&mut self.reconnect)
    }
}

impl Client {
    fn finish(&mut self, request_id: Uuid, error: String) {
        if matches!(&self.pending, Some(Request::Send { request_id: pending, .. }) if *pending == request_id)
        {
            self.pending = None;
            self.view.sending = false;
            self.view.error = error;
        }
    }
}

fn encode(request: &Request) -> String {
    serde_json::to_string(request).expect("request fields serialize to JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receive(client: &mut Client, event: Event) -> Option<String> {
        client.receive(&serde_json::to_string(&event).unwrap())
    }

    #[test]
    fn reconnect_resumes_history_and_replays_only_unacknowledged_send() {
        let mut client = Client::new("test ticket".into());
        let request_id = Uuid::from_u128(1);
        let message = Message {
            id: Uuid::from_u128(2),
            sequence: 1,
            author: "Ada".into(),
            body: "hello".into(),
        };
        let ready = || Event::Ready {
            channel: "general".into(),
        };
        receive(&mut client, ready());
        let sent = client.send(&request_id.to_string(), "hello".into());
        assert!(sent.is_some());
        receive(
            &mut client,
            Event::Messages {
                messages: vec![message.clone()],
            },
        );
        client.disconnected();
        client.set_ticket("next ticket".into());

        let opened: Request = serde_json::from_str(&client.open()).unwrap();
        assert!(matches!(
            opened,
            Request::Open {
                after: 1,
                token,
                ..
            } if token == "next ticket"
        ));
        assert_eq!(receive(&mut client, ready()), sent);
        receive(
            &mut client,
            Event::Messages {
                messages: vec![message],
            },
        );
        assert_eq!(client.view.messages.len(), 1);
        receive(&mut client, Event::Ack { request_id });
        assert_eq!(receive(&mut client, ready()), None);
    }
}
