// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The LXMF adapter for a round trip with stock LXMF, driven by
//! `crates/comms/oracle/lxmf_stock_round_trip.py`.
//!
//! It runs `LxmfAdapter` on an `OutriderCarrier` over a retinue endpoint listening
//! on TCP on loopback, under stock RNS 1.6.2's network stamp rules, and prints what
//! it does as lines the script reads: `LISTENING <port>` and `DESTINATION <hex>`
//! at start. It then reads `STOCK <hex>`, stock's delivery destination, from
//! stdin, sends stock one message through the adapter and prints `SENT <id>` and
//! `STATUS <status>`; then waits for stock's message and prints `RECEIVED <id>`,
//! its `TITLE` and `CONTENT` as hex, and `RECEIVED_STATUS <status>`.

use std::io::BufRead;
use std::sync::Arc;
use std::time::Duration;

use comms::lxmf_adapter::{
    LxmfAdapter, LxmfCarrier, MemoryLxmfHistory, OutriderCarrier, OutriderOptions,
};
use comms::{Direction, Draft, MessageBody, ProtocolAdapter};
use retinue::endpoint::Endpoint;
use retinue::identity::PrivateIdentity;
use retinue::network_stamp::NetworkStampPolicy;

const SEED: [u8; 64] = [0x4d; 64];
const TITLE: &str = "MURM TITLE";
const BODY: &str = "MURM BODY";
/// Stock mines a destination stamp before its announce goes out, which can take minutes.
const WAIT: Duration = Duration::from_secs(600);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_destination(text: &str) -> Option<[u8; 16]> {
    let text = text.trim();
    if text.len() != 32 {
        return None;
    }
    let mut destination = [0_u8; 16];
    for (index, byte) in destination.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(destination)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let version = std::env::var("RETINUE_STOCK_RNS").unwrap_or_else(|_| "1.6.2".into());
    let policy = NetworkStampPolicy::for_rns(&version)
        .ok_or("RETINUE_STOCK_RNS: want 1.6.0, 1.6.1 or 1.6.2")?;
    let identity = PrivateIdentity::from_secret_bytes(&SEED);
    let endpoint = Arc::new(Endpoint::with_network_stamp_policy(
        identity.clone(),
        policy,
    ));
    let address = endpoint.listen_tcp("127.0.0.1:0".parse()?).await?;
    println!("LISTENING {}", address.port());

    let carrier = Arc::new(OutriderCarrier::start(
        Arc::clone(&endpoint),
        identity,
        OutriderOptions {
            display_name: Some("Murm LXMF adapter".into()),
            stamp_cost: Some(8.0),
            announce_wait: WAIT,
            ..OutriderOptions::default()
        },
    )?);
    println!("DESTINATION {}", hex(&carrier.destination()));
    let adapter = LxmfAdapter::new(carrier.clone(), Arc::new(MemoryLxmfHistory::new()));
    let serving = tokio::spawn({
        let adapter = adapter.clone();
        async move { adapter.serve().await }
    });
    let announcing = tokio::spawn({
        let carrier = Arc::clone(&carrier);
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let _ = carrier.announce();
            }
        }
    });

    let line = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).map(|_| line)
    })
    .await??;
    let stock = line
        .strip_prefix("STOCK ")
        .and_then(parse_destination)
        .ok_or("expected STOCK <32 hex> on stdin")?;
    let conversation = LxmfAdapter::conversation_id(&stock);

    let mut draft = Draft::reply_to(conversation.clone());
    draft.subject = Some(TITLE.into());
    draft.body = BODY.into();
    let sent = adapter.send(&draft).await?;
    println!("SENT {}", sent.0);
    println!(
        "STATUS {:?}",
        adapter.delivery_status(&conversation, &sent).await?
    );
    if let Some(name) = carrier.display_name(&stock) {
        println!("STOCK_NAME {name}");
    }

    let received = tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(messages) = adapter.messages(&conversation).await
                && let Some(found) = messages
                    .into_iter()
                    .find(|message| message.direction == Direction::Incoming)
            {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| "timed out waiting for stock's message")?;
    println!("RECEIVED {}", received.id.0);
    println!(
        "TITLE {}",
        hex(received.subject.unwrap_or_default().as_bytes())
    );
    let MessageBody::PlainText(content) = received.body else {
        return Err("a received LXMF body is plain text".into());
    };
    println!("CONTENT {}", hex(content.as_bytes()));
    println!(
        "RECEIVED_STATUS {:?}",
        adapter.delivery_status(&conversation, &received.id).await?
    );
    println!("CONVERSATIONS {}", adapter.conversations().await?.len());

    // Let the last proof leave before the interface goes.
    tokio::time::sleep(Duration::from_secs(2)).await;
    announcing.abort();
    serving.abort();
    endpoint.shutdown(Duration::from_secs(2)).await;
    println!("DONE");
    Ok(())
}
