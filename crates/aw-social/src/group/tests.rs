use super::*;

fn member(who: &Identity, name: &str) -> Member {
    Member {
        id: who.id().into(),
        keys: who.keys().clone(),
        name: name.into(),
        left: false,
        by: String::new(),
        at: 0,
        reach: Reach::default(),
        reach_ms: 0.0,
        record: None,
    }
}

fn people<const N: usize>() -> [Identity; N] {
    std::array::from_fn(|_| Identity::generate().unwrap())
}

/// A group A made, with the others added by A in turn, on each one's own copy.
fn group_of<const N: usize>(who: &[Identity; N]) -> [Group; N] {
    let mut g = Group::new("Crew", &who[0], &member(&who[0], "p0"));
    for (i, p) in who.iter().enumerate().skip(1) {
        assert!(g.add_member(&member(p, &format!("p{i}")), &who[0]));
    }
    // The maker holds the key; the others have the log, as it reaches them.
    std::array::from_fn(|i| match i {
        0 => g.clone(),
        _ => Group::from_copy(&g.copy()).unwrap(),
    })
}

fn both_ways(a: &mut Group, b: &mut Group) {
    a.merge(&b.copy());
    b.merge(&a.copy());
}

/// The events nothing comes after yet.
fn heads(g: &Group) -> Vec<String> {
    let named: BTreeSet<&String> = g.events.iter().flat_map(|e| &e.parents).collect();
    g.events
        .iter()
        .map(Event::id)
        .filter(|id| !named.contains(id))
        .collect()
}

fn latest(g: &Group) -> u64 {
    g.events.iter().map(|e| e.at).max().unwrap()
}

/// A copy holding just this one event, as someone would send it.
fn lone(g: &Group, event: Event) -> GroupCopy {
    GroupCopy {
        id: g.id.clone(),
        events: vec![event],
        seen: BTreeMap::new(),
    }
}

fn names(g: &Group) -> Vec<String> {
    g.live_members().map(|m| m.name.clone()).collect()
}

#[test]
fn a_new_group_has_one_text_and_one_voice_channel_and_a_key() {
    let [a] = people();
    let g = Group::new("Group 1", &a, &member(&a, "Chris"));
    assert_eq!(g.name, "Group 1");
    assert_eq!(names(&g), ["Chris"]);
    let kinds: Vec<ChannelKind> = g.live_channels().map(|c| c.kind).collect();
    assert_eq!(kinds.len(), 2);
    assert!(kinds.contains(&ChannelKind::Text) && kinds.contains(&ChannelKind::Voice));
    // The group's ID is the start of the ID of the event that made it.
    assert!(g.events[0].id().starts_with(&g.id));
    assert!(is_node_id(&g.id));
    assert!(g.key().is_some() && g.missing_key().is_none());
    assert_eq!(g.history().len(), 3);
    assert!(g.history().iter().all(|entry| entry.applied));
}

#[test]
fn copies_agree_whatever_order_the_events_arrive_in() {
    let who: [Identity; 3] = people();
    let [mut ga, mut gb, mut gc] = group_of(&who);
    // Apart, each changes something.
    assert!(ga.rename("Night shift", &who[0]));
    assert!(
        gb.add_channel("Clips", ChannelKind::Text, &who[1])
            .is_some()
    );
    assert!(gc.rename("Day shift", &who[2]));
    let [d] = people();
    assert!(gc.add_member(&member(&d, "D"), &who[2]));
    // A gets B's then C's; B gets everything at once, backwards.
    ga.merge(&gb.copy());
    ga.merge(&gc.copy());
    let mut all = gc.copy();
    all.events.extend(ga.copy().events);
    all.events.reverse();
    gb.merge(&all);
    gc.merge(&gb.copy());
    for g in [&gb, &gc] {
        assert_eq!(g.name, ga.name);
        assert_eq!(
            g.members.keys().collect::<Vec<_>>(),
            ga.members.keys().collect::<Vec<_>>()
        );
        assert_eq!(g.channels, ga.channels);
        assert_eq!(g.version(), ga.version());
        assert_eq!(g.history(), ga.history());
    }
    // Two renames at once: the longer-standing member's is replayed first, so the
    // newer member's is the one that shows. Either way, everyone sees the same.
    assert_eq!(ga.name, "Day shift");
    assert_eq!(ga.live_members().count(), 4);
    assert_eq!(ga.live_channels().count(), 3);
    // Nothing new: nothing changes.
    assert!(!ga.merge(&gb.copy()));
}

#[test]
fn someone_taken_out_is_out_everywhere_and_cannot_come_back_alone() {
    let who: [Identity; 3] = people();
    let [mut ga, mut gb, mut gc] = group_of(&who);
    let (a, b, c) = (&who[0], &who[1], &who[2]);
    assert!(ga.kick(c.id(), a));
    assert!(!ga.is_member(c.id()) && ga.was_kicked(c.id()));
    // B was away: it catches up from A, and C is out there too.
    assert!(gb.is_member(c.id()));
    assert!(gb.merge(&ga.copy()));
    assert!(!gb.is_member(c.id()));
    // C, on its own copy, hears of it and can change nothing any more.
    gc.merge(&ga.copy());
    assert!(!gc.is_member(c.id()));
    assert!(!gc.add_member(&member(c, "C"), c));
    assert!(!gc.rename("Mine", c));
    // C signs its own way back in anyway, on top of the latest events.
    let back = Event::sign(
        c,
        heads(&ga),
        latest(&ga) + 1,
        Action::Add {
            id: c.id().into(),
            keys: c.keys().clone(),
            name: "C".into(),
        },
    );
    gb.merge(&lone(&gb, back));
    assert!(!gb.is_member(c.id()));
    // And an event that says B did it, signed by C: not B's signature, not taken.
    let mut forged = Event::sign(
        c,
        heads(&ga),
        latest(&ga) + 2,
        Action::Add {
            id: c.id().into(),
            keys: c.keys().clone(),
            name: "C".into(),
        },
    );
    forged.by = b.id().into();
    let before = gb.events.len();
    assert!(!gb.merge(&lone(&gb, forged)));
    assert_eq!(gb.events.len(), before);
    // A member adding them is the way back.
    assert!(gb.add_member(&member(c, "C"), b));
    assert!(gb.is_member(c.id()) && !gb.was_kicked(c.id()));
    ga.merge(&gb.copy());
    assert!(ga.is_member(c.id()));
}

#[test]
fn what_a_removed_member_signed_without_seeing_the_removal_is_void() {
    let who: [Identity; 3] = people();
    let [d, e] = people();
    let (a, b, c) = (&who[0], &who[1], &who[2]);
    // Whoever does the removing, newer or longer-standing than the one removed.
    for (remover, removed) in [(a, c), (c, b)] {
        let [mut g, _, _] = group_of(&who);
        let (old_heads, then) = (heads(&g), latest(&g));
        assert!(g.kick(removed.id(), remover));
        // The removed member backdates an add and a rename to before the removal.
        let add = Event::sign(
            removed,
            old_heads.clone(),
            then + 1,
            Action::Add {
                id: d.id().into(),
                keys: d.keys().clone(),
                name: "D".into(),
            },
        );
        let rename = Event::sign(
            removed,
            old_heads.clone(),
            then + 1,
            Action::Rename {
                name: "Taken over".into(),
            },
        );
        let add_id = add.id();
        let mut copy = lone(&g, add);
        copy.events.push(rename);
        assert!(g.merge(&copy), "the events are kept in the log");
        assert!(!g.is_member(d.id()));
        assert_eq!(g.name, "Crew");
        assert!(!g.is_member(removed.id()));
        let entry = g.history().iter().find(|x| x.event.id() == add_id).unwrap();
        assert!(!entry.applied);
        // The member they tried to bring in can do nothing either.
        let by_d = Event::sign(
            &d,
            vec![add_id],
            then + 5,
            Action::Add {
                id: e.id().into(),
                keys: e.keys().clone(),
                name: "E".into(),
            },
        );
        g.merge(&lone(&g, by_d));
        assert!(!g.is_member(e.id()));
    }
}

#[test]
fn of_two_members_taking_each_other_out_at_once_the_longer_standing_one_stays() {
    let who: [Identity; 3] = people();
    let (b, c) = (&who[1], &who[2]);
    for b_first in [true, false] {
        let [mut ga, mut gb, mut gc] = group_of(&who);
        assert!(gb.kick(c.id(), b));
        assert!(gc.kick(b.id(), c));
        if b_first {
            ga.merge(&gb.copy());
            ga.merge(&gc.copy());
        } else {
            ga.merge(&gc.copy());
            ga.merge(&gb.copy());
        }
        both_ways(&mut gb, &mut gc);
        for g in [&ga, &gb, &gc] {
            assert!(g.is_member(b.id()), "B joined before C");
            assert!(!g.is_member(c.id()));
            assert_eq!(g.version(), ga.version());
        }
        // The key that counts is the one B named.
        assert_eq!(ga.key_id(), gb.key_id());
        assert!(gb.key().is_some() && gc.key().is_none());
    }
}

#[test]
fn nobody_gives_themself_a_longer_standing() {
    let who: [Identity; 3] = people();
    let (b, c) = (&who[1], &who[2]);
    let [mut ga, mut gb, mut gc] = group_of(&who);
    // C signs an "add" of itself right after the group was made.
    let early = Event::sign(
        c,
        vec![ga.events[0].id()],
        ga.events[0].at + 1,
        Action::Add {
            id: c.id().into(),
            keys: c.keys().clone(),
            name: "C".into(),
        },
    );
    ga.merge(&lone(&ga, early));
    assert!(gb.kick(c.id(), b));
    assert!(gc.kick(b.id(), c));
    ga.merge(&gc.copy());
    ga.merge(&gb.copy());
    assert!(ga.is_member(b.id()) && !ga.is_member(c.id()));
}

#[test]
fn leaving_is_final_until_a_member_adds_them_back() {
    let who: [Identity; 3] = people();
    let [mut ga, _, mut gc] = group_of(&who);
    let (a, b, c) = (&who[0], &who[1], &who[2]);
    let (old_heads, then) = (heads(&gc), latest(&gc));
    assert!(gc.leave(c));
    assert!(!gc.is_member(c.id()) && !gc.was_kicked(c.id()));
    assert!(gc.rekey_due());
    assert!(!gc.add_member(&member(c, "C"), c));
    ga.merge(&gc.copy());
    assert!(!ga.is_member(c.id()));
    // What C signs beside its own leaving, as if it had not left yet, is void: a
    // rename, and taking someone out.
    let rename = Event::sign(
        c,
        old_heads.clone(),
        then + 1,
        Action::Rename {
            name: "Ghost".into(),
        },
    );
    let kick = Event::sign(
        c,
        old_heads,
        then + 1,
        Action::Remove {
            id: b.id().into(),
            key: Some(GroupKey::new().id),
        },
    );
    let mut copy = lone(&ga, rename);
    copy.events.push(kick);
    ga.merge(&copy);
    assert_eq!(ga.name, "Crew");
    assert!(ga.is_member(b.id()));
    // A adds C back.
    assert!(ga.add_member(&member(c, "C"), a));
    assert!(ga.is_member(c.id()));
}

#[test]
fn an_add_that_did_not_see_the_removal_does_not_bring_them_back() {
    let who: [Identity; 3] = people();
    let [mut ga, _, _] = group_of(&who);
    let (a, b, c) = (&who[0], &who[1], &who[2]);
    assert!(ga.leave(c));
    let (old_heads, then) = (heads(&ga), latest(&ga));
    assert!(ga.add_member(&member(c, "C"), a));
    assert!(ga.kick(c.id(), a));
    // B, who had only seen C leave, adds C back at the same time as A's second
    // removal: the removal wins.
    let stale = Event::sign(
        b,
        old_heads,
        then + 1,
        Action::Add {
            id: c.id().into(),
            keys: c.keys().clone(),
            name: "C".into(),
        },
    );
    ga.merge(&lone(&ga, stale));
    assert!(!ga.is_member(c.id()));
}

#[test]
fn every_removal_names_a_new_key_that_the_one_removed_never_gets() {
    let who: [Identity; 3] = people();
    let [mut ga, mut gb, mut gc] = group_of(&who);
    let (a, b, c) = (&who[0], &who[1], &who[2]);
    // Members hand each other the key in sealed messages; here, by hand.
    let first = ga.key().unwrap().clone();
    assert!(gb.missing_key().is_some());
    assert!(gb.take_key(&first.key));
    assert!(gc.take_key(&first.key));
    assert!(!gb.take_key(&first.key), "held already");

    assert!(ga.kick(c.id(), a));
    let second = ga.key().unwrap().clone();
    assert_ne!(second.id, first.id);
    gb.merge(&ga.copy());
    gc.merge(&ga.copy());
    // B knows which key is current but does not hold it until a member hands it over.
    assert_eq!(gb.missing_key(), Some(second.id.as_str()));
    assert!(!gb.take_key(&first.key), "not the key the log names");
    assert!(!gb.take_key(&GroupKey::new().key), "a key nobody named");
    assert!(!gb.take_key("not a key"));
    assert!(gb.take_key(&second.key));
    assert_eq!(gb.key(), Some(&second));
    // C sees that there is a new key, and has only the old one.
    assert_eq!(gc.key_id(), Some(second.id.as_str()));
    assert!(gc.key().is_none());

    // Someone leaving names no key: a member who stays does, once.
    assert!(gb.leave(b));
    ga.merge(&gb.copy());
    assert!(ga.rekey_due() && ga.key_id() == Some(second.id.as_str()));
    assert!(ga.rekey_if_due(a));
    assert!(!ga.rekey_due() && !ga.rekey_if_due(a));
    assert_ne!(ga.key_id(), Some(second.id.as_str()));
    // B cannot name the key it leaves behind.
    let own = Event::sign(
        b,
        heads(&ga),
        latest(&ga) + 1,
        Action::Rekey {
            key: GroupKey::new().id,
        },
    );
    let key_before = ga.key_id().map(str::to_string);
    ga.merge(&lone(&ga, own));
    assert_eq!(ga.key_id().map(str::to_string), key_before);
}

#[test]
fn events_are_checked_one_by_one_whoever_sends_them() {
    let who: [Identity; 2] = people();
    let [stranger] = people();
    let [mut g, _] = group_of(&who);
    let (a, b) = (&who[0], &who[1]);
    let rename = |name: &str| Action::Rename { name: name.into() };
    let refused = |g: &Group, event: Event| {
        let mut mine = g.clone();
        assert!(!mine.merge(&lone(g, event)));
        assert_eq!(mine.events.len(), g.events.len());
    };
    // Changed after it was signed.
    let mut changed = Event::sign(b, heads(&g), latest(&g) + 1, rename("One"));
    changed.action = rename("Two");
    refused(&g, changed);
    // From someone the log never brought in.
    refused(
        &g,
        Event::sign(&stranger, heads(&g), latest(&g) + 1, rename("Hi")),
    );
    // Stamped before what it names, or far ahead of this PC's clock.
    refused(&g, Event::sign(b, heads(&g), latest(&g), rename("Early")));
    let far = now_ms() as u64 + MAX_AHEAD_MS + 60_000;
    refused(&g, Event::sign(b, heads(&g), far, rename("Late")));
    // Naming an event that is not here.
    let unknown = vec![hex(&crypto::sha256(b"nothing"))];
    refused(&g, Event::sign(b, unknown, latest(&g) + 1, rename("Lost")));
    // Parents out of order, or a name far too long.
    let mut unsorted = Event::sign(b, heads(&g), latest(&g) + 1, rename("X"));
    unsorted.parents = vec![unsorted.parents[0].clone(), g.events[0].id()];
    unsorted.parents.sort_by(|x, y| y.cmp(x));
    assert!(!unsorted.well_formed());
    refused(&g, unsorted);
    refused(
        &g,
        Event::sign(b, heads(&g), latest(&g) + 1, rename(&"x".repeat(500))),
    );
    // Another group's beginning, or a second one for this group.
    let other = Group::new("Other", a, &member(a, "A"));
    refused(&g, other.events[0].clone());
    let mut copy = other.copy();
    copy.id = g.id.clone();
    assert!(!g.merge(&copy));
    assert!(
        Group::from_copy(&copy).is_none(),
        "no event made a group with that ID"
    );
    // A sound one goes in.
    let ok = Event::sign(b, heads(&g), latest(&g) + 1, rename("Fine"));
    let copy = lone(&g, ok);
    assert!(g.merge(&copy));
    assert_eq!(g.name, "Fine");
}

#[test]
fn a_group_is_rebuilt_from_a_copy_and_from_disk() {
    let who: [Identity; 2] = people();
    let [g, _] = group_of(&who);
    let copy = g.copy();
    let rebuilt = Group::from_copy(&copy).unwrap();
    assert_eq!(
        rebuilt.members.keys().collect::<Vec<_>>(),
        g.members.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        (rebuilt.name.as_str(), rebuilt.version()),
        (g.name.as_str(), g.version())
    );
    // A copy for others never holds a key; what is kept on this PC does.
    let key = g.key().unwrap().key.clone();
    assert!(!serde_json::to_string(&copy).unwrap().contains(&key));
    let stored = serde_json::to_string(&g).unwrap();
    assert!(stored.contains(&key));
    let back: Group = serde_json::from_str(&stored).unwrap();
    assert_eq!(back, g);
    // A stored group whose log has no beginning is refused, not read as empty.
    let mut broken = copy.clone();
    broken.events.remove(0);
    let text = serde_json::to_string(&serde_json::json!({
        "id": broken.id, "events": broken.events, "seen": {}, "keys": [],
    }))
    .unwrap();
    assert!(serde_json::from_str::<Group>(&text).is_err());
}

#[test]
fn someone_taken_out_is_shown_the_log_up_to_their_removal_and_no_further() {
    let who: [Identity; 3] = people();
    let [d] = people();
    let [mut ga, _, mut gc] = group_of(&who);
    let (a, c) = (&who[0], &who[2]);
    assert!(ga.kick(c.id(), a));
    assert!(ga.add_member(&member(&d, "D"), a));
    let removal = ga.removal_of(c.id()).unwrap().clone();
    assert!(matches!(&removal.action, Action::Remove { id, .. } if id == c.id()));
    assert!(ga.removal_of(a.id()).is_none());
    let shown = ga.copy_until(&removal);
    assert!(shown.events.len() < ga.copy().events.len());
    assert!(shown.seen.is_empty());
    assert!(gc.merge(&shown));
    assert!(!gc.is_member(c.id()));
    assert!(gc.has_event(&removal.id()));
    assert!(
        !gc.members.contains_key(d.id()),
        "what came after is not shown"
    );
}

#[test]
fn where_a_member_was_seen_spreads_beside_the_log() {
    let who: [Identity; 3] = people();
    let [mut ga, _, mut gc] = group_of(&who);
    let b = &who[1];
    let reach = |addr: &str| Reach {
        addresses: vec![addr.into()],
        rendezvous: None,
        media: Vec::new(),
        relays: Vec::new(),
    };
    // C met B at a new address; A has not.
    let entry = gc.members.get_mut(b.id()).unwrap();
    entry.reach = reach("10.0.0.2:47800");
    entry.reach_ms = now_ms();
    assert_ne!(ga.version(), gc.version());
    assert!(ga.merge(&gc.copy()));
    assert_eq!(ga.version(), gc.version());
    assert_eq!(ga.members[b.id()].reach.addresses, ["10.0.0.2:47800"]);
    // An address "seen" far in the future is not believed.
    let mut planted = gc.copy();
    let seen = planted.seen.get_mut(b.id()).unwrap();
    seen.reach = reach("9.9.9.9:1");
    seen.reach_ms = now_ms() + 10.0 * crate::social::REACH_AHEAD_MS;
    ga.merge(&planted);
    assert_eq!(ga.members[b.id()].reach.addresses, ["10.0.0.2:47800"]);
    // A record that is not signed by the member it names is dropped.
    let forged = AddressRecord::make(&who[2], 9, reach("6.6.6.6:1"), [0; 32], None);
    let mut planted = gc.copy();
    planted.seen.get_mut(b.id()).unwrap().record = Some(forged);
    ga.merge(&planted);
    assert!(ga.members[b.id()].record.is_none());
    // B's own record is taken, and what it says becomes where B is.
    let own = AddressRecord::make(b, 1, reach("7.7.7.7:47800"), [0; 32], None);
    let mut carried = gc.copy();
    carried.seen.get_mut(b.id()).unwrap().record = Some(own.clone());
    assert!(ga.merge(&carried));
    assert_eq!(ga.members[b.id()].record, Some(own));
    assert!(
        ga.members[b.id()]
            .reach
            .addresses
            .contains(&"7.7.7.7:47800".to_string())
    );
}

#[test]
fn a_groups_picture_reaches_every_member_through_the_log() {
    let who: [Identity; 2] = people();
    let [mut a, mut b] = group_of(&who);
    assert_eq!(a.icon, None);
    let colors = Icon::Gradient {
        from: "#eb6f92".into(),
        to: "#31748f".into(),
    };
    assert!(a.set_icon(Some(colors.clone()), &who[0]));
    // The same again changes nothing, and adds nothing to the log.
    let events = a.events.len();
    assert!(!a.set_icon(Some(colors.clone()), &who[0]));
    assert_eq!(a.events.len(), events);
    both_ways(&mut a, &mut b);
    assert_eq!(b.icon, Some(colors));

    // Any member may change it, as any member may rename the group; the later one stands.
    let picture = Icon::Picture {
        hash: "ab".repeat(32),
    };
    assert!(b.set_icon(Some(picture.clone()), &who[1]));
    both_ways(&mut a, &mut b);
    assert_eq!(a.icon, Some(picture));
    assert!(a.set_icon(None, &who[0]));
    both_ways(&mut a, &mut b);
    assert_eq!(b.icon, None);

    // Colors that are not colors, and a hash that is not one, are not signed here and
    // not taken from anyone.
    let bad = [
        Icon::Gradient {
            from: "red".into(),
            to: "#31748f".into(),
        },
        Icon::Picture {
            hash: "../x".into(),
        },
    ];
    for icon in bad {
        assert!(!a.set_icon(Some(icon.clone()), &who[0]));
        let event = Event::sign(
            &who[1],
            heads(&a),
            latest(&a) + 1,
            Action::SetIcon { icon: Some(icon) },
        );
        let mut mine = a.clone();
        assert!(!mine.merge(&lone(&a, event)));
    }
    // What one costs in the log: an event of a few hundred bytes.
    let cost = serde_json::to_vec(a.events.last().unwrap()).unwrap().len();
    assert!(cost < 600, "{cost}");
}
