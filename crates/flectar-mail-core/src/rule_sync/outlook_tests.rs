use super::*;
use serde_json::json;

const MOST: i64 = 2_147_483_647;

fn folder(local: i64, graph: &str, role: Option<&str>) -> Folder {
    Folder {
        local,
        graph: graph.into(),
        role: role.map(str::to_owned),
    }
}

fn context() -> Context {
    Context {
        account_id: 1,
        folders: vec![
            folder(10, "AAMk-receipts", None),
            folder(11, "AAMk-archive", Some(roles::ARCHIVE)),
            folder(12, "AAMk-deleted", Some(roles::TRASH)),
            folder(13, "AAMk-junk", Some(roles::SPAM)),
            folder(14, "AAMk-inbox", Some(roles::INBOX)),
        ],
    }
}

fn condition(field: RuleField, op: RuleOp, value: &str) -> RuleCondition {
    RuleCondition {
        field,
        header: String::new(),
        op,
        value: value.into(),
        negate: false,
    }
}

fn not(condition: RuleCondition) -> RuleCondition {
    RuleCondition {
        negate: true,
        ..condition
    }
}

fn from_is(value: &str) -> RuleCondition {
    condition(RuleField::From, RuleOp::Is, value)
}

fn from(value: &str) -> RuleCondition {
    condition(RuleField::From, RuleOp::Contains, value)
}

fn subject(value: &str) -> RuleCondition {
    condition(RuleField::Subject, RuleOp::Contains, value)
}

fn attachments() -> RuleCondition {
    condition(RuleField::Attachments, RuleOp::Exists, "")
}

fn size(op: RuleOp, kb: &str) -> RuleCondition {
    condition(RuleField::Size, op, kb)
}

fn rule(match_all: bool, conditions: Vec<RuleCondition>, actions: Vec<RuleAction>) -> MailRule {
    MailRule {
        id: 0,
        account_id: Some(1),
        name: "Bills".into(),
        enabled: true,
        match_all,
        conditions,
        actions,
        stop: false,
    }
}

/// `item` as Graph lists it: with an id, a place and what Graph tells.
fn listed(item: &Value) -> Value {
    let mut item = item.clone();
    item["id"] = json!("AQAAAJ5dZqA=");
    item["sequence"] = json!(3);
    item["hasError"] = json!(false);
    item["isReadOnly"] = json!(false);
    item
}

fn address(address: &str) -> Value {
    json!({ "emailAddress": { "address": address } })
}

#[test]
fn each_condition_of_the_table_maps_both_ways() {
    let cases = [
        (
            from_is("billing@shop.example"),
            json!({ "fromAddresses": [address("billing@shop.example")] }),
        ),
        (from("shop"), json!({ "senderContains": ["shop"] })),
        (
            condition(RuleField::ToOrCc, RuleOp::Is, "team@work.example"),
            json!({ "sentToAddresses": [address("team@work.example")] }),
        ),
        (
            condition(RuleField::ToOrCc, RuleOp::Contains, "team"),
            json!({ "recipientContains": ["team"] }),
        ),
        (
            subject("Invoice"),
            json!({ "subjectContains": ["Invoice"] }),
        ),
        (
            condition(RuleField::Body, RuleOp::Contains, "unsubscribe"),
            json!({ "bodyContains": ["unsubscribe"] }),
        ),
        (attachments(), json!({ "hasAttachments": true })),
        (
            size(RuleOp::Over, "5120"),
            json!({ "withinSizeRange": { "minimumSize": 5121, "maximumSize": MOST } }),
        ),
        (
            size(RuleOp::Under, "100"),
            json!({ "withinSizeRange": { "minimumSize": 0, "maximumSize": 99 } }),
        ),
    ];
    for (condition, conditions) in cases {
        let rule = rule(true, vec![condition], vec![RuleAction::MarkRead]);
        let item = render(&rule, &context()).unwrap();
        assert_eq!(
            item,
            json!({
                "displayName": "Bills",
                "isEnabled": true,
                "conditions": conditions,
                "actions": { "markAsRead": true },
            }),
            "{rule:?}"
        );
        assert_eq!(parse(&listed(&item), &context()), Ok(rule));
    }
}

#[test]
fn several_conditions_map_both_ways() {
    let cases = [
        // "All": each predicate once.
        (
            true,
            vec![from_is("billing@shop.example"), subject("Invoice")],
            json!({
                "fromAddresses": [address("billing@shop.example")],
                "subjectContains": ["Invoice"],
            }),
            None,
        ),
        // "Any": one predicate with all the values.
        (
            false,
            vec![from_is("a@one.example"), from_is("b@two.example")],
            json!({ "fromAddresses": [address("a@one.example"), address("b@two.example")] }),
            None,
        ),
        // The negated conditions of "all" are the exceptions.
        (
            true,
            vec![from("shop"), not(subject("sale")), not(subject("promo"))],
            json!({ "senderContains": ["shop"] }),
            Some(json!({ "subjectContains": ["sale", "promo"] })),
        ),
        (
            true,
            vec![
                from("shop"),
                not(attachments()),
                not(size(RuleOp::Over, "10")),
            ],
            json!({ "senderContains": ["shop"] }),
            Some(json!({
                "hasAttachments": true,
                "withinSizeRange": { "minimumSize": 11, "maximumSize": MOST },
            })),
        ),
    ];
    for (match_all, conditions, predicates, exceptions) in cases {
        let rule = rule(match_all, conditions, vec![RuleAction::Archive]);
        let item = render(&rule, &context()).unwrap();
        assert_eq!(item["conditions"], predicates, "{rule:?}");
        assert_eq!(item.get("exceptions"), exceptions.as_ref(), "{rule:?}");
        assert_eq!(parse(&listed(&item), &context()), Ok(rule));
    }
}

#[test]
fn each_action_of_the_table_maps_both_ways() {
    let cases = [
        (
            vec![RuleAction::Move { folder: 10 }],
            json!({ "moveToFolder": "AAMk-receipts" }),
        ),
        (
            vec![RuleAction::Archive],
            json!({ "moveToFolder": "AAMk-archive" }),
        ),
        (vec![RuleAction::Trash], json!({ "delete": true })),
        (
            vec![RuleAction::Junk],
            json!({ "moveToFolder": "AAMk-junk" }),
        ),
        (vec![RuleAction::MarkRead], json!({ "markAsRead": true })),
        (
            vec![RuleAction::Move { folder: 10 }, RuleAction::MarkRead],
            json!({ "moveToFolder": "AAMk-receipts", "markAsRead": true }),
        ),
    ];
    for (actions, item_actions) in cases {
        let rule = rule(true, vec![from_is("billing@shop.example")], actions);
        let item = render(&rule, &context()).unwrap();
        assert_eq!(item["actions"], item_actions, "{rule:?}");
        assert_eq!(parse(&listed(&item), &context()), Ok(rule));
    }
}

#[test]
fn the_name_on_or_off_and_stop_here_go_to_outlook() {
    let mut rule = rule(true, vec![from("shop")], vec![RuleAction::Archive]);
    rule.name = "Shop mail".into();
    rule.enabled = false;
    rule.stop = true;
    let item = render(&rule, &context()).unwrap();
    assert_eq!(item["displayName"], "Shop mail");
    assert_eq!(item["isEnabled"], false);
    assert_eq!(item["actions"]["stopProcessingRules"], true);
    assert_eq!(parse(&listed(&item), &context()), Ok(rule));
}

#[test]
fn actions_that_mean_the_same_come_back_as_one() {
    let cases = [
        (
            RuleAction::Move { folder: 12 },
            json!({ "delete": true }),
            RuleAction::Trash,
        ),
        (
            RuleAction::Move { folder: 11 },
            json!({ "moveToFolder": "AAMk-archive" }),
            RuleAction::Archive,
        ),
        (
            RuleAction::Move { folder: 13 },
            json!({ "moveToFolder": "AAMk-junk" }),
            RuleAction::Junk,
        ),
    ];
    for (action, item_actions, back) in cases {
        let item = render(&rule(true, vec![from("shop")], vec![action]), &context()).unwrap();
        assert_eq!(item["actions"], item_actions);
        assert_eq!(parse(&item, &context()).unwrap().actions, vec![back]);
    }
    // Outlook can file mail in Deleted Items, which is a delete.
    let moved = json!({
        "displayName": "Bills",
        "isEnabled": true,
        "conditions": { "senderContains": ["shop"] },
        "actions": { "moveToFolder": "AAMk-deleted" },
    });
    assert_eq!(
        parse(&moved, &context()).unwrap().actions,
        vec![RuleAction::Trash]
    );
    assert_eq!(
        canonical(&moved, &context())["actions"],
        json!({ "delete": true })
    );
}

#[test]
fn only_show_in_stays_on_this_device() {
    let plain = rule(true, vec![from("shop")], vec![RuleAction::Archive]);
    let mut tabbed = plain.clone();
    tabbed.actions.push(RuleAction::ShowIn {
        tab: "important".into(),
    });
    assert_eq!(
        render(&tabbed, &context()).unwrap(),
        render(&plain, &context()).unwrap()
    );
    assert_eq!(digest(&tabbed), digest(&plain));
    let mut renamed = plain.clone();
    renamed.name = "Shop".into();
    assert_ne!(digest(&renamed), digest(&plain));
    assert_eq!(
        local(&tabbed),
        Local {
            tabs: vec!["important".into()],
            ..Local::default()
        }
    );
}

#[test]
fn rules_that_outlook_cant_run_stay_on_this_device() {
    let header = RuleCondition {
        header: "X-Spam-Flag".into(),
        ..condition(RuleField::Header, RuleOp::Contains, "yes")
    };
    let condition_cases = [
        (
            true,
            vec![condition(RuleField::To, RuleOp::Contains, "me")],
            RuleHereWhy::Field,
        ),
        (
            true,
            vec![condition(RuleField::Cc, RuleOp::Contains, "me")],
            RuleHereWhy::Field,
        ),
        (
            true,
            vec![condition(RuleField::MailingList, RuleOp::Contains, "news")],
            RuleHereWhy::Field,
        ),
        (true, vec![header], RuleHereWhy::Field),
        (
            true,
            vec![condition(RuleField::Subject, RuleOp::Matches, "^Re")],
            RuleHereWhy::Pattern,
        ),
        (
            true,
            vec![condition(RuleField::Subject, RuleOp::StartsWith, "Re")],
            RuleHereWhy::Compare,
        ),
        (
            true,
            vec![condition(RuleField::Subject, RuleOp::EndsWith, "!")],
            RuleHereWhy::Compare,
        ),
        (
            true,
            vec![condition(RuleField::Subject, RuleOp::Is, "Hello")],
            RuleHereWhy::Compare,
        ),
        (true, vec![from_is("Ana Lopez")], RuleHereWhy::Compare),
        // "Any" across two predicates: Graph combines them with AND.
        (
            false,
            vec![from_is("a@one.example"), subject("Invoice")],
            RuleHereWhy::Combined,
        ),
        (
            false,
            vec![from("shop"), not(from("store"))],
            RuleHereWhy::Combined,
        ),
        // "All" with two values of one predicate: Graph lists are OR.
        (
            true,
            vec![from("shop"), from("store")],
            RuleHereWhy::Combined,
        ),
        (
            true,
            vec![size(RuleOp::Over, "10"), size(RuleOp::Under, "100")],
            RuleHereWhy::Combined,
        ),
        (true, vec![size(RuleOp::Under, "0")], RuleHereWhy::Size),
        (true, vec![], RuleHereWhy::Unsupported),
        (true, vec![not(from("shop"))], RuleHereWhy::Unsupported),
    ];
    for (match_all, conditions, why) in condition_cases {
        let rule = rule(match_all, conditions, vec![RuleAction::MarkRead]);
        assert_eq!(render(&rule, &context()), Err(why), "{rule:?}");
    }
    let action_cases = [
        (vec![RuleAction::Star], RuleHereWhy::Action),
        (vec![RuleAction::Label { label: 3 }], RuleHereWhy::Action),
        (vec![RuleAction::Copy { folder: 10 }], RuleHereWhy::Action),
        (
            vec![RuleAction::ShowIn {
                tab: "other".into(),
            }],
            RuleHereWhy::Action,
        ),
        (vec![RuleAction::Move { folder: 99 }], RuleHereWhy::Folder),
    ];
    for (actions, why) in action_cases {
        let rule = rule(true, vec![from("shop")], actions);
        assert_eq!(render(&rule, &context()), Err(why), "{rule:?}");
    }
    let bare = Context {
        account_id: 1,
        folders: Vec::new(),
    };
    let archive = rule(true, vec![from("shop")], vec![RuleAction::Archive]);
    assert_eq!(render(&archive, &bare), Err(RuleHereWhy::Folder));
    let global = MailRule {
        account_id: None,
        ..archive
    };
    assert_eq!(render(&global, &context()), Err(RuleHereWhy::AllAccounts));
}

#[test]
fn inbox_rules_that_rules_cant_express_are_read_only() {
    let item = |conditions: Value, actions: Value| {
        json!({
            "displayName": "Theirs",
            "isEnabled": true,
            "conditions": conditions,
            "actions": actions,
        })
    };
    let shop = json!({ "senderContains": ["shop"] });
    let read = json!({ "markAsRead": true });
    let to_sam = json!([address("sam@example.org")]);
    let mut cases = vec![
        (
            item(shop.clone(), json!({ "forwardTo": to_sam })),
            ReadOnlyWhy::Forward,
        ),
        (
            item(shop.clone(), json!({ "forwardAsAttachmentTo": to_sam })),
            ReadOnlyWhy::Forward,
        ),
        (
            item(shop.clone(), json!({ "redirectTo": to_sam })),
            ReadOnlyWhy::Forward,
        ),
        (
            item(shop.clone(), json!({ "permanentDelete": true })),
            ReadOnlyWhy::DeleteForGood,
        ),
        (
            item(shop.clone(), json!({ "copyToFolder": "AAMk-receipts" })),
            ReadOnlyWhy::Action,
        ),
        (
            item(
                shop.clone(),
                json!({ "assignCategories": ["Red category"] }),
            ),
            ReadOnlyWhy::Categories,
        ),
        (
            item(shop.clone(), json!({ "markImportance": "high" })),
            ReadOnlyWhy::Importance,
        ),
        (
            item(shop.clone(), json!({ "moveToFolder": "AAMk-gone" })),
            ReadOnlyWhy::Missing,
        ),
        (
            item(shop.clone(), json!({ "stopProcessingRules": true })),
            ReadOnlyWhy::Action,
        ),
        (
            item(json!({ "importance": "high" }), read.clone()),
            ReadOnlyWhy::Condition,
        ),
        (
            item(json!({ "sentToMe": true }), read.clone()),
            ReadOnlyWhy::Condition,
        ),
        (
            item(json!({ "isAutomaticReply": true }), read.clone()),
            ReadOnlyWhy::Condition,
        ),
        (item(json!({}), read.clone()), ReadOnlyWhy::NoConditions),
        (
            item(
                json!({ "senderContains": ["a", "b"], "subjectContains": ["c"] }),
                read.clone(),
            ),
            ReadOnlyWhy::Combined,
        ),
        (
            item(
                json!({ "withinSizeRange": { "minimumSize": 10, "maximumSize": 100 } }),
                read.clone(),
            ),
            ReadOnlyWhy::Combined,
        ),
        (
            json!({
                "displayName": "Theirs",
                "conditions": { "senderContains": ["a", "b"] },
                "exceptions": { "subjectContains": ["c"] },
                "actions": read,
            }),
            ReadOnlyWhy::Combined,
        ),
        // A value that a rule would test another way.
        (
            item(
                json!({ "fromAddresses": [address("Billing team")] }),
                read.clone(),
            ),
            ReadOnlyWhy::Condition,
        ),
    ];
    let mut locked = item(shop.clone(), read.clone());
    locked["isReadOnly"] = json!(true);
    cases.push((locked, ReadOnlyWhy::Locked));
    let mut failed = item(shop, read);
    failed["hasError"] = json!(true);
    cases.push((failed, ReadOnlyWhy::Error));
    for (item, why) in cases {
        assert_eq!(parse(&item, &context()), Err(why), "{item}");
    }
}

#[test]
fn each_imported_inbox_rule_renders_back_to_the_same_canonical_rule() {
    let items = [
        // As Graph lists it, with names, nulls and defaults.
        json!({
            "@odata.type": "#microsoft.graph.messageRule",
            "id": "AQAAAJ5dZqA=",
            "displayName": "Bills",
            "sequence": 2,
            "isEnabled": true,
            "hasError": false,
            "isReadOnly": false,
            "conditions": {
                "fromAddresses": [
                    { "emailAddress": { "name": "Billing", "address": "billing@shop.example" } },
                ],
                "sentToMe": false,
                "importance": null,
            },
            "exceptions": null,
            "actions": {
                "moveToFolder": "AAMk-receipts",
                "stopProcessingRules": true,
                "markAsRead": false,
                "forwardTo": [],
            },
        }),
        json!({
            "id": "2",
            "displayName": "Newsletters",
            "sequence": 3,
            "isEnabled": false,
            "conditions": { "senderContains": ["news", "digest"] },
            "actions": { "delete": true },
        }),
        json!({
            "id": "3",
            "displayName": "Big",
            "sequence": 4,
            "isEnabled": true,
            "conditions": {
                "withinSizeRange": { "minimumSize": 10_241, "maximumSize": MOST },
                "hasAttachments": true,
            },
            "exceptions": { "subjectContains": ["keep"], "bodyContains": ["urgent"] },
            "actions": { "moveToFolder": "AAMk-archive" },
        }),
        json!({
            "id": "4",
            "displayName": "Old trash",
            "isEnabled": true,
            "conditions": { "recipientContains": ["team"] },
            "actions": { "moveToFolder": "AAMk-deleted", "markAsRead": true },
        }),
    ];
    for item in items {
        let rule = parse(&item, &context()).unwrap_or_else(|why| panic!("{item}: {why:?}"));
        let rendered = render(&rule, &context()).unwrap();
        assert_eq!(
            canonical(&rendered, &context()),
            canonical(&item, &context()),
            "{item}"
        );
    }
}

#[test]
fn the_editor_tells_where_outlook_matches_differently() {
    assert_eq!(note(&from("shop")), Some(SyncNote::Differently));
    assert_eq!(note(&from_is("billing@shop.example")), None);
    assert_eq!(
        note(&condition(RuleField::ToOrCc, RuleOp::Contains, "team")),
        Some(SyncNote::Differently)
    );
    assert_eq!(note(&subject("Invoice")), Some(SyncNote::Differently));
    assert_eq!(
        note(&condition(RuleField::Body, RuleOp::Contains, "sale")),
        Some(SyncNote::Differently)
    );
    assert_eq!(note(&attachments()), Some(SyncNote::Attachments));
    assert_eq!(note(&size(RuleOp::Under, "10")), Some(SyncNote::Size));
}

#[test]
fn the_editor_tells_that_outlook_goes_on_after_a_move_without_stop_here() {
    let mut moves = rule(
        true,
        vec![from("shop")],
        vec![RuleAction::Move { folder: 10 }],
    );
    assert_eq!(notes(&moves), vec![SyncNote::AfterMove]);
    moves.stop = true;
    assert_eq!(notes(&moves), vec![]);
    let reads = rule(true, vec![from("shop")], vec![RuleAction::MarkRead]);
    assert_eq!(notes(&reads), vec![]);
}
