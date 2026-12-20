use std::time::Duration;

use super::*;

const NEW: [(&str, u8); 1] = [(TAG_D, 6)];
const HOME: [(&str, u8); 1] = [(TAG_A, 2)];

fn three() -> [MemoryTransport; 3] {
    let nodes = MemoryTransport::mesh(&[peer(31), peer(11), peer(41)]);
    nodes.try_into().ok().unwrap()
}

fn of_the_new_machine() -> Presented {
    let keys = (public(30), public(31));
    Presented {
        persona: signed_listing(5, &NEW, CREATED),
        device: signed_device(&listing(5, &NEW), NEW[0], keys, None),
    }
}

fn of_the_acceptor() -> Presented {
    let keys = (public(10), public(11));
    Presented {
        persona: signed_listing(1, &HOME, CREATED),
        device: signed_device(&listing(1, &HOME), HOME[0], keys, None),
    }
}

fn documents(offered: &Offered) -> Result<&Presented, DoorError> {
    match offered {
        Offered::Documents(presented) => Ok(presented),
        Offered::Proof(_) => Err(DoorError::NotAccepted),
    }
}

fn accepting(master: u8) -> impl FnOnce(&Uuid, &[u8; 32]) -> bool {
    move |id, key| *key == public(master) && *id == persona_uuid(&public(master))
}

async fn knock(
    from: &MemoryTransport,
    a: &MemoryTransport,
    presented: &Presented,
    held: &mut Directory,
) -> Result<ListedDevice, DoorError> {
    let limits = DoorLimits::default();
    let mut outbound = from
        .connect_session(a.local_peer_id(), alpn())
        .await
        .unwrap();
    let offered = Offered::Documents(presented.clone());
    send_offered(&mut outbound.stream, &offered, &limits)
        .await
        .unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    let ours = Offered::Documents(of_the_acceptor());
    accept_at_door(
        &mut inbound.stream,
        inbound.peer,
        &ours,
        &limits,
        |theirs, carrier| take_presented(held, documents(theirs)?, carrier, accepting(5)),
    )
    .await
}

#[tokio::test]
async fn a_machine_never_seen_is_admitted_on_the_documents_it_presents() {
    let [n, a, _x] = three();
    let (mut held_by_n, mut held_by_a) = (Directory::new(), Directory::new());
    let limits = DoorLimits::default();
    let mut outbound = n.connect_session(a.local_peer_id(), alpn()).await.unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    assert_eq!(admit(&held_by_a, &inbound), Err(Refused::Unlisted));

    let ours_n = Offered::Documents(of_the_new_machine());
    let ours_a = Offered::Documents(of_the_acceptor());
    let peer_n = inbound.peer;
    let (dialled, accepted) = tokio::join!(
        dial_at_door(
            &mut outbound.stream,
            a.local_peer_id(),
            &ours_n,
            &limits,
            |theirs, carrier| {
                take_presented(&mut held_by_n, documents(theirs)?, carrier, accepting(1))
            }
        ),
        accept_at_door(
            &mut inbound.stream,
            peer_n,
            &ours_a,
            &limits,
            |theirs, carrier| {
                take_presented(&mut held_by_a, documents(theirs)?, carrier, accepting(5))
            }
        ),
    );
    let (dialled, accepted) = (dialled.unwrap(), accepted.unwrap());
    assert_eq!(accepted.tag, TAG_D);
    assert_eq!(accepted.persona, persona_uuid(&public(5)));
    assert_eq!(accepted.author, Some(public(30)));
    assert_eq!(accepted.carrier, n.local_peer_id());
    assert_eq!(dialled.tag, TAG_A);
    assert_eq!(dialled.carrier, a.local_peer_id());

    assert_eq!(route(&held_by_a, &public(30)).unwrap().tag, TAG_D);
    assert_eq!(route(&held_by_n, &public(10)).unwrap().tag, TAG_A);
    assert_eq!(admit(&held_by_a, &inbound).unwrap().tag, TAG_D);
    let kept = held_by_a.persona_text(&persona_uuid(&public(5)));
    assert_eq!(kept, Some(of_the_new_machine().persona.as_str()));

    outbound.stream.write_all(b"ping").await.unwrap();
    let mut read = [0; 4];
    inbound.stream.read_exact(&mut read).await.unwrap();
    assert_eq!(&read, b"ping");
}

#[tokio::test]
async fn a_persona_the_app_does_not_accept_is_refused_with_its_documents() {
    let [n, a, _x] = three();
    let mut held = Directory::new();
    let limits = DoorLimits::default();
    let mut outbound = n.connect_session(a.local_peer_id(), alpn()).await.unwrap();
    let offered = Offered::Documents(of_the_new_machine());
    send_offered(&mut outbound.stream, &offered, &limits)
        .await
        .unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    let ours = Offered::Documents(of_the_acceptor());
    let peer = inbound.peer;
    let refused = accept_at_door(
        &mut inbound.stream,
        peer,
        &ours,
        &limits,
        |theirs, carrier| take_presented(&mut held, documents(theirs)?, carrier, |_, _| false),
    )
    .await;
    assert!(
        matches!(refused, Err(DoorError::NotAccepted)),
        "{refused:?}"
    );
    assert_eq!(held.personas().count(), 0, "nothing of a stranger is kept");

    drop(inbound);
    let heard = read_offered(&mut outbound.stream, &limits).await;
    assert!(matches!(heard, Err(DoorError::Io(_))), "{heard:?}");
}

#[tokio::test]
async fn documents_that_do_not_answer_for_the_session_are_refused() {
    let [n, a, x] = three();
    let good = of_the_new_machine();

    let mut held = Directory::new();
    let borrowed = knock(&x, &a, &good, &mut held).await;
    assert!(
        matches!(borrowed, Err(DoorError::Refused(Refused::Unlisted))),
        "{borrowed:?}"
    );
    assert_eq!(knock(&n, &a, &good, &mut held).await.unwrap().tag, TAG_D);

    for changed in [
        Presented {
            persona: good.persona.replace(TAG_D, TAG_C),
            ..good.clone()
        },
        Presented {
            device: good.device.replace("mesh", "mash"),
            ..good.clone()
        },
    ] {
        let mut held = Directory::new();
        let refused = knock(&n, &a, &changed, &mut held).await;
        assert!(matches!(refused, Err(DoorError::Invalid(_))), "{refused:?}");
    }

    let other = [(TAG_C, 8)];
    let elsewhere = Presented {
        device: signed_device(
            &listing(7, &other),
            other[0],
            (public(30), public(31)),
            None,
        ),
        ..good.clone()
    };
    let mut held = Directory::new();
    let refused = knock(&n, &a, &elsewhere, &mut held).await;
    assert!(matches!(refused, Err(DoorError::Invalid(_))), "{refused:?}");

    let mut held = Directory::new();
    held.take_persona(&signed_listing(5, &[], LATER)).unwrap();
    let refused = knock(&n, &a, &good, &mut held).await;
    assert!(matches!(refused, Err(DoorError::Invalid(_))), "{refused:?}");
    assert_eq!(route(&held, &public(30)), Err(Refused::Unlisted));

    let mut held = Directory::new();
    let anonymous = take_presented(&mut held, &good, None, accepting(5));
    assert!(
        matches!(anonymous, Err(DoorError::Refused(Refused::Unauthenticated))),
        "{anonymous:?}"
    );
    assert_eq!(held.personas().count(), 0);
}

#[tokio::test]
async fn a_silent_closed_oversized_or_unreadable_end_stays_outside() {
    let [n, a, _x] = three();
    let good = Offered::Documents(of_the_new_machine());
    let brief = DoorLimits {
        wait: Duration::from_millis(50),
        ..DoorLimits::default()
    };
    let small = DoorLimits {
        max_document: 16,
        ..DoorLimits::default()
    };

    let mut outbound = n.connect(a.local_peer_id(), alpn()).await.unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    let silent = read_offered(&mut inbound.stream, &brief).await;
    assert!(matches!(silent, Err(DoorError::TimedOut)), "{silent:?}");
    outbound.write_all(&[2, 1, 0]).await.unwrap();
    drop(outbound);
    let closed = read_offered(&mut inbound.stream, &brief).await;
    assert!(matches!(closed, Err(DoorError::Io(_))), "{closed:?}");

    let mut outbound = n.connect(a.local_peer_id(), alpn()).await.unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    send_offered(&mut outbound, &good, &DoorLimits::default())
        .await
        .unwrap();
    let large = read_offered(&mut inbound.stream, &small).await;
    assert!(matches!(large, Err(DoorError::TooLarge)), "{large:?}");
    let unsent = send_offered(&mut outbound, &good, &small).await;
    assert!(matches!(unsent, Err(DoorError::TooLarge)), "{unsent:?}");

    for frame in [
        &[1u8, 1, 0, 0, 0, 0][..],
        &[2, 9][..],
        &[2, 1, 0, 0, 0, 1, 0xff][..],
    ] {
        let mut outbound = n.connect(a.local_peer_id(), alpn()).await.unwrap();
        let mut inbound = a.accept(alpn()).await.unwrap();
        outbound.write_all(frame).await.unwrap();
        let unread = read_offered(&mut inbound.stream, &brief).await;
        assert!(matches!(unread, Err(DoorError::Malformed)), "{unread:?}");
    }
}

#[tokio::test]
async fn a_proof_crosses_the_door_as_bytes_under_the_same_limits() {
    let [n, a, _x] = three();
    let limits = DoorLimits::default();
    let small = DoorLimits {
        max_document: 16,
        ..DoorLimits::default()
    };
    let proof = Offered::Proof(b"an attestation".to_vec());
    let ours = Offered::Documents(of_the_acceptor());

    let mut outbound = n.connect(a.local_peer_id(), alpn()).await.unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    let peer = inbound.peer;
    let (sent, judged) = tokio::join!(
        dial_at_door(
            &mut outbound,
            a.local_peer_id(),
            &proof,
            &limits,
            |theirs, _| { Ok(theirs.clone()) }
        ),
        accept_at_door(
            &mut inbound.stream,
            peer,
            &ours,
            &limits,
            |theirs, carrier| {
                match theirs {
                    Offered::Proof(bytes) if carrier == Some(n.local_peer_id()) => {
                        Ok(bytes.clone())
                    },
                    _ => Err(DoorError::NotAccepted),
                }
            }
        ),
    );
    assert_eq!(judged.unwrap(), b"an attestation");
    assert_eq!(
        sent.unwrap(),
        ours,
        "the acceptor answered with its documents"
    );

    let mut outbound = n.connect(a.local_peer_id(), alpn()).await.unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    let large = Offered::Proof(vec![7; 17]);
    send_offered(&mut outbound, &large, &limits).await.unwrap();
    let refused = read_offered(&mut inbound.stream, &small).await;
    assert!(matches!(refused, Err(DoorError::TooLarge)), "{refused:?}");
    let unsent = send_offered(&mut outbound, &large, &small).await;
    assert!(matches!(unsent, Err(DoorError::TooLarge)), "{unsent:?}");
    let fits = Offered::Proof(vec![7; 16]);
    let mut outbound = n.connect(a.local_peer_id(), alpn()).await.unwrap();
    let mut inbound = a.accept(alpn()).await.unwrap();
    send_offered(&mut outbound, &fits, &small).await.unwrap();
    assert_eq!(
        read_offered(&mut inbound.stream, &small).await.unwrap(),
        fits
    );
}
