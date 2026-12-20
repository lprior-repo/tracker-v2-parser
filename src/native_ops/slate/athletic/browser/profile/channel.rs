use super::{CallId, Connection, Event, EventMessage, Message, SessionId, Value};
use anyhow::{Context, Result, ensure};
use chromiumoxide::types::MethodId;
use futures::StreamExt;
use std::collections::HashMap;
use tokio::sync::mpsc;

struct Request {
    slot: u8,
    local: CallId,
    method: MethodId,
    session: Option<SessionId>,
    params: Value,
}

pub(super) struct Channel {
    slot: u8,
    next: usize,
    outgoing: mpsc::Sender<Request>,
    incoming: mpsc::Receiver<Message<Event>>,
}

impl Channel {
    pub(super) fn submit_command(
        &mut self,
        method: MethodId,
        session: Option<SessionId>,
        params: Value,
    ) -> Result<CallId> {
        let local = CallId::new(self.next);
        self.next = self.next.checked_add(1).context("Chrome command limit")?;
        self.outgoing
            .try_send(Request {
                slot: self.slot,
                local,
                method,
                session,
                params,
            })
            .map_err(|_| anyhow::anyhow!("Chrome command queue unavailable"))?;
        Ok(local)
    }
    pub(super) async fn receive(&mut self) -> Result<Message<Event>> {
        self.incoming
            .recv()
            .await
            .context("Chrome connection closed")
    }
}

#[derive(Default)]
struct Routes {
    calls: HashMap<CallId, (u8, CallId, bool)>,
    tabs: HashMap<String, u8>,
}
impl Routes {
    fn route(&mut self, message: &mut Message<Event>) -> Result<Option<u8>> {
        match message {
            Message::Event(event) => {
                Ok(event.session_id().and_then(|id| self.tabs.get(id)).copied())
            }
            Message::Response(response) => {
                let (slot, local, attach) = self
                    .calls
                    .remove(&response.id)
                    .context("Unknown Chrome response")?;
                if attach && response.error.is_none() {
                    let session = response
                        .result
                        .as_ref()
                        .and_then(|v| v.get("sessionId"))
                        .and_then(Value::as_str)
                        .context("Missing Chrome session")?;
                    ensure!(!self.tabs.contains_key(session), "Duplicate tab session");
                    self.tabs.retain(|_, owner| *owner != slot);
                    self.tabs.insert(session.to_owned(), slot);
                }
                response.id = local;
                Ok(Some(slot))
            }
        }
    }
    fn send(&mut self, client: &mut Connection<Event>, req: Request) -> Result<()> {
        if let Some(session) = &req.session {
            let id: &str = session.as_ref();
            ensure!(
                self.tabs.get(id) == Some(&req.slot),
                "Mismatched tab session"
            );
        }
        let attach = req.method == "Target.attachToTarget";
        let id = client.submit_command(req.method, req.session, req.params)?;
        ensure!(
            self.calls
                .insert(id, (req.slot, req.local, attach))
                .is_none(),
            "Duplicate Chrome call"
        );
        Ok(())
    }
}

async fn pump(
    mut client: Connection<Event>,
    mut requests: mpsc::Receiver<Request>,
    outputs: Vec<mpsc::Sender<Message<Event>>>,
) -> Result<()> {
    let mut routes = Routes::default();
    loop {
        tokio::select! {
            request=requests.recv()=>match request {
                Some(req)=>routes.send(&mut client,req)?,
                None=>return Ok(()),
            },
            event=client.next()=>{
                let mut message=event.context("Chrome disconnected")?.map_err(|_|anyhow::anyhow!("Chrome communication failed"))?;
                if let Some(slot)=routes.route(&mut message)? {
                    outputs.get(usize::from(slot)).context("Invalid Chrome slot")?.try_send(message)
                        .map_err(|_|anyhow::anyhow!("Chrome event queue unavailable"))?;
                }
            }
        }
    }
}

pub(super) fn channels(client: Connection<Event>, slots: u8) -> Vec<Channel> {
    let (outgoing, requests) = mpsc::channel(128);
    let (outputs, channels) = (0..slots)
        .map(|slot| {
            let (output, incoming) = mpsc::channel(512);
            (
                output,
                Channel {
                    slot,
                    next: 0,
                    outgoing: outgoing.clone(),
                    incoming,
                },
            )
        })
        .unzip();
    tokio::spawn(async move {
        if let Err(error) = pump(client, requests, outputs).await {
            eprintln!("Shared Chrome transport stopped | {error}");
        }
    });
    channels
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn given_two_tabs_when_replies_arrive_out_of_order_then_route_by_wire_id_and_session()
    -> Result<()> {
        let mut routes = Routes::default();
        for (id, slot) in [(4, 0), (5, 1)] {
            routes
                .calls
                .insert(CallId::new(id), (slot, CallId::new(0), true));
        }
        for (id, slot, session) in [(5, 1, "second"), (4, 0, "first")] {
            let mut reply =
                serde_json::from_value(json!({"id":id,"result":{"sessionId":session}}))?;
            assert_eq!(routes.route(&mut reply)?, Some(slot));
            assert!(matches!(reply,Message::Response(r) if r.id==CallId::new(0)));
        }
        for (session, slot) in [("first", Some(0)), ("second", Some(1)), ("other", None)] {
            let mut event = serde_json::from_value(
                json!({"method":"Network.responseReceived","sessionId":session,"params":{"response":{"status":429}}}),
            )?;
            assert_eq!(routes.route(&mut event)?, slot);
        }
        Ok(())
    }
    #[test]
    fn given_a_reused_slot_when_the_old_tab_emits_then_never_deliver_it_to_the_new_tab()
    -> Result<()> {
        let mut routes = Routes::default();
        routes.tabs.insert("old".to_owned(), 1);
        routes
            .calls
            .insert(CallId::new(1), (1, CallId::new(2), true));
        let mut reply = serde_json::from_value(json!({"id":1,"result":{"sessionId":"new"}}))?;
        assert_eq!(routes.route(&mut reply)?, Some(1));
        assert!(!routes.tabs.contains_key("old"));
        assert!(routes.route(&mut reply).is_err());
        Ok(())
    }
}
