use super::{xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST};
use crate::macho::word;
use std::collections::HashMap;

const SERVICE: &[u8] = b"com.apple.WebBookmarks.webbookmarksd";

pub(super) struct WebBookmarks {
    service: u32,
    channels: HashMap<u32, u32>,
}

impl WebBookmarks {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.service || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, port: u32) {
        self.channels
            .retain(|server, client| *server != port && *client != port);
    }
}

impl Mach {
    pub(crate) fn install_web_bookmarks(&mut self) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let service = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), service);
        self.web_bookmarks = Some(WebBookmarks {
            service,
            channels: HashMap::new(),
        });
        Some(())
    }

    pub(super) fn web_bookmarks_message(
        &mut self,
        destination: u32,
        request: &[u8],
    ) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let bits = word(request, 0);
        let reply = word(request, 12);
        let message = word(request, 20);
        let body = &request[HEADER_SIZE..];
        if destination == self.web_bookmarks.as_ref().unwrap().service {
            if (bits, reply, message) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (server, client) = self.open_xpc_channel(body)?;
            self.web_bookmarks
                .as_mut()
                .unwrap()
                .channels
                .insert(server, client);
            return Ok(());
        }
        if (bits, reply, message) != (0x13, 0, xpc::MESSAGE) {
            return Err(SEND_INVALID_DATA);
        }
        checked_subscription(body)
    }
}

fn checked_subscription(body: &[u8]) -> Result<(), u32> {
    let fields = xpc::Dictionary::from_message(body)?.fields();
    let selector = xpc::text(
        fields
            .get(b"XPCMessageSelectorNameKey".as_slice())
            .ok_or(SEND_INVALID_DATA)?,
    )?;
    let arguments = fields
        .get(b"XPCMessageArgumentsKey".as_slice())
        .ok_or(SEND_INVALID_DATA)?;
    let argument = xpc::dictionary(&[
        (
            b"XPCArgumentValueKey",
            &xpc::string(b"xpc_value_self_proxy"),
        ),
        (b"XPCArgumentTypeKey", &xpc::string(b"@")),
    ]);
    // Reading-list listeners have no updates when this guest has no synced bookmarks.
    if fields.len() == 2
        && matches!(
            selector,
            b"registerClientForReadingListUpdates:" | b"unregisterClientForReadingListUpdates:"
        )
        && *arguments == xpc::array(&[&argument])
    {
        Ok(())
    } else {
        Err(SEND_INVALID_DATA)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_list_accepts_only_the_original_subscription_operations() {
        let argument = xpc::dictionary(&[
            (
                b"XPCArgumentValueKey",
                &xpc::string(b"xpc_value_self_proxy"),
            ),
            (b"XPCArgumentTypeKey", &xpc::string(b"@")),
        ]);
        let arguments = xpc::array(&[&argument]);
        let invocation = |selector| {
            xpc::message(&[
                (b"XPCMessageSelectorNameKey", &xpc::string(selector)),
                (b"XPCMessageArgumentsKey", &arguments),
            ])
        };
        assert_eq!(
            checked_subscription(&invocation(b"registerClientForReadingListUpdates:")),
            Ok(())
        );
        assert_eq!(
            checked_subscription(&invocation(b"unregisterClientForReadingListUpdates:")),
            Ok(())
        );
        assert_eq!(
            checked_subscription(&invocation(b"open:")),
            Err(SEND_INVALID_DATA)
        );
        assert_eq!(
            checked_subscription(&invocation(b"registerClientForReadingListUpdates:")[..20]),
            Err(SEND_INVALID_DATA)
        );
    }
}
