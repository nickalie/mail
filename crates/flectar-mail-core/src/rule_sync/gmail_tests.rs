use super::*;
use crate::db::testutil;
use serde_json::json;

/// Account 1: folder 20 and label 30 are Gmail's Label_7, label 31 is
/// Label_8, folder 21 is Label_9 with no label here.
fn context() -> Context {
    let role = |role: &str| Some(role.to_owned());
    Context {
        account_id: 1,
        labels: vec![
            UserLabel {
                id: "Label_7".into(),
                folder: Some(20),
                label: Some(30),
            },
            UserLabel {
                id: "Label_8".into(),
                folder: None,
                label: Some(31),
            },
            UserLabel {
                id: "Label_9".into(),
                folder: Some(21),
                label: None,
            },
        ],
        roles: HashMap::from([
            (1, role(roles::INBOX)),
            (2, role(roles::ARCHIVE)),
            (3, role(roles::TRASH)),
            (4, role(roles::SPAM)),
            (5, role(roles::ALL)),
            (6, role(roles::SENT)),
            (20, None),
            (21, None),
        ]),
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

fn from(value: &str) -> RuleCondition {
    condition(RuleField::From, RuleOp::Contains, value)
}

fn from_is(value: &str) -> RuleCondition {
    condition(RuleField::From, RuleOp::Is, value)
}

fn subject(value: &str) -> RuleCondition {
    condition(RuleField::Subject, RuleOp::Contains, value)
}

fn size(op: RuleOp, kb: &str) -> RuleCondition {
    condition(RuleField::Size, op, kb)
}

fn attachments() -> RuleCondition {
    condition(RuleField::Attachments, RuleOp::Exists, "")
}

/// A rule of account 1 with the name that a filter gives it.
fn rule(match_all: bool, conditions: Vec<RuleCondition>, actions: Vec<RuleAction>) -> MailRule {
    let mut rule = MailRule {
        id: 0,
        account_id: Some(1),
        name: String::new(),
        enabled: true,
        match_all,
        conditions,
        actions,
        stop: false,
    };
    rule.name = name(&rule);
    rule
}

/// `item` as Gmail lists it, with an id.
fn listed(item: &Value) -> Value {
    let mut item = item.clone();
    item["id"] = json!("ANe1Bmj");
    item
}

#[test]
fn each_condition_of_the_table_maps_both_ways() {
    let cases = [
        (vec![from("shop")], json!({ "from": "shop" })),
        (
            vec![from_is("billing@shop.example")],
            json!({ "from": "billing@shop.example" }),
        ),
        (
            vec![condition(RuleField::ToOrCc, RuleOp::Contains, "team")],
            json!({ "to": "team" }),
        ),
        (
            vec![condition(
                RuleField::ToOrCc,
                RuleOp::Is,
                "team@work.example",
            )],
            json!({ "to": "team@work.example" }),
        ),
        (
            vec![condition(RuleField::Cc, RuleOp::Contains, "boss")],
            json!({ "query": "cc:\"boss\"" }),
        ),
        (vec![subject("Invoice")], json!({ "subject": "Invoice" })),
        (
            vec![condition(
                RuleField::MailingList,
                RuleOp::Contains,
                "news.example",
            )],
            json!({ "query": "list:\"news.example\"" }),
        ),
        (
            vec![condition(RuleField::Body, RuleOp::Contains, "unsubscribe")],
            json!({ "query": "\"unsubscribe\"" }),
        ),
        (vec![attachments()], json!({ "hasAttachment": true })),
        (
            vec![size(RuleOp::Over, "5120")],
            json!({ "size": 5_242_880, "sizeComparison": "larger" }),
        ),
        (
            vec![size(RuleOp::Under, "100")],
            json!({ "size": 102_400, "sizeComparison": "smaller" }),
        ),
        (
            vec![not(from("shop"))],
            json!({ "query": "-from:\"shop\"" }),
        ),
        (
            vec![not(attachments())],
            json!({ "query": "-has:attachment" }),
        ),
        (
            vec![not(size(RuleOp::Over, "10"))],
            json!({ "query": "-larger:10240" }),
        ),
        (
            vec![not(condition(RuleField::Cc, RuleOp::Contains, "boss"))],
            json!({ "query": "-cc:\"boss\"" }),
        ),
    ];
    for (conditions, criteria) in cases {
        let rule = rule(true, conditions, vec![RuleAction::MarkRead]);
        let item = render(&rule, &context()).unwrap();
        assert_eq!(
            item,
            json!({ "criteria": criteria, "action": { "removeLabelIds": ["UNREAD"] } }),
            "{rule:?}"
        );
        assert_eq!(parse(&listed(&item), &context()), Ok(rule));
    }
}

#[test]
fn several_conditions_map_both_ways() {
    let cases = [
        // "All" with a field for each condition uses the fields.
        (
            true,
            vec![from("shop"), subject("Invoice"), size(RuleOp::Over, "1")],
            json!({
                "from": "shop",
                "subject": "Invoice",
                "size": 1024,
                "sizeComparison": "larger",
            }),
        ),
        // Else a search, from the templates.
        (
            true,
            vec![
                from("shop"),
                condition(RuleField::Cc, RuleOp::Contains, "boss"),
            ],
            json!({ "query": "from:\"shop\" cc:\"boss\"" }),
        ),
        (
            true,
            vec![from("shop"), from("store")],
            json!({ "query": "from:\"shop\" from:\"store\"" }),
        ),
        (
            true,
            vec![from("shop"), not(subject("sale"))],
            json!({ "query": "from:\"shop\" -subject:\"sale\"" }),
        ),
        // "Any" is a search in braces.
        (
            false,
            vec![from("shop"), subject("Invoice")],
            json!({ "query": "{from:\"shop\" subject:\"Invoice\"}" }),
        ),
        (
            false,
            vec![size(RuleOp::Over, "5120"), size(RuleOp::Under, "1")],
            json!({ "query": "{larger:5242880 smaller:1024}" }),
        ),
        // A field would read more in these values than words.
        (
            true,
            vec![subject("Re: hello")],
            json!({ "query": "subject:\"Re: hello\"" }),
        ),
        (
            true,
            vec![from("shop OR store")],
            json!({ "query": "from:\"shop OR store\"" }),
        ),
    ];
    for (match_all, conditions, criteria) in cases {
        let rule = rule(match_all, conditions, vec![RuleAction::Star]);
        let item = render(&rule, &context()).unwrap();
        assert_eq!(item["criteria"], criteria, "{rule:?}");
        assert_eq!(parse(&listed(&item), &context()), Ok(rule));
    }
}

#[test]
fn each_action_of_the_table_maps_both_ways() {
    let cases = [
        (
            vec![RuleAction::Move { folder: 20 }],
            json!({ "addLabelIds": ["Label_7"], "removeLabelIds": ["INBOX"] }),
        ),
        (vec![RuleAction::Trash], json!({ "addLabelIds": ["TRASH"] })),
        (
            vec![RuleAction::Label { label: 31 }],
            json!({ "addLabelIds": ["Label_8"] }),
        ),
        // A label that is a folder too adds it and leaves mail in the Inbox.
        (
            vec![RuleAction::Label { label: 30 }],
            json!({ "addLabelIds": ["Label_7"] }),
        ),
        (
            vec![RuleAction::MarkRead],
            json!({ "removeLabelIds": ["UNREAD"] }),
        ),
        (
            vec![RuleAction::Star],
            json!({ "addLabelIds": ["STARRED"] }),
        ),
        (
            vec![RuleAction::Archive],
            json!({ "removeLabelIds": ["INBOX"] }),
        ),
        (
            vec![
                RuleAction::Move { folder: 20 },
                RuleAction::MarkRead,
                RuleAction::Star,
            ],
            json!({
                "addLabelIds": ["Label_7", "STARRED"],
                "removeLabelIds": ["INBOX", "UNREAD"],
            }),
        ),
    ];
    for (actions, action) in cases {
        let rule = rule(true, vec![from_is("billing@shop.example")], actions);
        let item = render(&rule, &context()).unwrap();
        assert_eq!(item["action"], action, "{rule:?}");
        assert_eq!(parse(&listed(&item), &context()), Ok(rule));
    }
}

#[test]
fn actions_that_mean_the_same_come_back_as_one() {
    let cases = [
        (
            RuleAction::Move { folder: 2 },
            json!({ "removeLabelIds": ["INBOX"] }),
            RuleAction::Archive,
        ),
        (
            RuleAction::Move { folder: 5 },
            json!({ "removeLabelIds": ["INBOX"] }),
            RuleAction::Archive,
        ),
        (
            RuleAction::Move { folder: 3 },
            json!({ "addLabelIds": ["TRASH"] }),
            RuleAction::Trash,
        ),
    ];
    for (action, item_action, back) in cases {
        let item = render(&rule(true, vec![from("shop")], vec![action]), &context()).unwrap();
        assert_eq!(item["action"], item_action);
        assert_eq!(parse(&item, &context()).unwrap().actions, vec![back]);
    }
}

#[test]
fn device_only_parts_change_no_filter() {
    let plain = rule(true, vec![from("shop")], vec![RuleAction::Archive]);
    let mut device = plain.clone();
    device.name = "Shopping".into();
    device.stop = true;
    device.enabled = false;
    device.actions.push(RuleAction::ShowIn {
        tab: "important".into(),
    });
    assert_eq!(
        render(&device, &context()).unwrap(),
        render(&plain, &context()).unwrap()
    );
    assert_eq!(digest(&device), digest(&plain));
    assert_ne!(
        digest(&rule(true, vec![from("store")], vec![RuleAction::Archive])),
        digest(&plain)
    );
    assert_eq!(
        local(&device),
        Local {
            name: Some("Shopping".into()),
            tabs: vec!["important".into()],
            stop: Some(true),
            enabled: Some(false),
        }
    );
}

#[test]
fn rules_that_gmail_cant_run_stay_on_this_device() {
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
        (true, vec![subject("say \"hi\"")], RuleHereWhy::Quote),
        (true, vec![], RuleHereWhy::Unsupported),
        (
            true,
            vec![size(RuleOp::Over, "10"), size(RuleOp::Under, "100")],
            RuleHereWhy::Combined,
        ),
        (true, vec![size(RuleOp::Over, "3000000")], RuleHereWhy::Size),
    ];
    for (match_all, conditions, why) in condition_cases {
        let rule = rule(match_all, conditions, vec![RuleAction::Star]);
        assert_eq!(render(&rule, &context()), Err(why), "{rule:?}");
    }
    let action_cases = [
        (vec![RuleAction::Junk], RuleHereWhy::Action),
        (vec![RuleAction::Move { folder: 4 }], RuleHereWhy::Action),
        (vec![RuleAction::Move { folder: 6 }], RuleHereWhy::Action),
        (vec![RuleAction::Copy { folder: 20 }], RuleHereWhy::Action),
        (
            vec![RuleAction::ShowIn {
                tab: "other".into(),
            }],
            RuleHereWhy::Action,
        ),
        (
            vec![
                RuleAction::Move { folder: 20 },
                RuleAction::Label { label: 31 },
            ],
            RuleHereWhy::Labels,
        ),
        (vec![RuleAction::Move { folder: 99 }], RuleHereWhy::Folder),
        (vec![RuleAction::Label { label: 99 }], RuleHereWhy::Label),
    ];
    for (actions, why) in action_cases {
        let rule = rule(true, vec![from("shop")], actions);
        assert_eq!(render(&rule, &context()), Err(why), "{rule:?}");
    }
    let global = MailRule {
        account_id: None,
        ..rule(true, vec![from("shop")], vec![RuleAction::Star])
    };
    assert_eq!(render(&global, &context()), Err(RuleHereWhy::AllAccounts));
}

#[test]
fn filters_that_rules_cant_express_are_read_only() {
    let from_shop = json!({ "from": "shop" });
    let cases = [
        (
            json!({ "criteria": from_shop, "action": { "forward": "sam@example.org" } }),
            ReadOnlyWhy::Forward,
        ),
        (
            json!({ "criteria": from_shop, "action": { "addLabelIds": ["IMPORTANT"] } }),
            ReadOnlyWhy::Importance,
        ),
        (
            json!({ "criteria": from_shop, "action": { "removeLabelIds": ["IMPORTANT"] } }),
            ReadOnlyWhy::Importance,
        ),
        (
            json!({ "criteria": from_shop, "action": { "addLabelIds": ["CATEGORY_PROMOTIONS"] } }),
            ReadOnlyWhy::Categories,
        ),
        (
            json!({ "criteria": from_shop, "action": { "removeLabelIds": ["SPAM"] } }),
            ReadOnlyWhy::Action,
        ),
        (
            json!({ "criteria": from_shop, "action": { "addLabelIds": ["SPAM"] } }),
            ReadOnlyWhy::Action,
        ),
        (
            json!({ "criteria": from_shop, "action": { "removeLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::Action,
        ),
        (
            json!({ "criteria": from_shop, "action": { "addLabelIds": ["Label_99"] } }),
            ReadOnlyWhy::Missing,
        ),
        // A folder here, which a filter adds and leaves mail in the Inbox.
        (
            json!({ "criteria": from_shop, "action": { "addLabelIds": ["Label_9"] } }),
            ReadOnlyWhy::Action,
        ),
        (
            json!({
                "criteria": from_shop,
                "action": { "addLabelIds": ["Label_7", "Label_8"] },
            }),
            ReadOnlyWhy::Action,
        ),
        (
            json!({
                "criteria": from_shop,
                "action": { "addLabelIds": ["TRASH"], "removeLabelIds": ["INBOX"] },
            }),
            ReadOnlyWhy::Action,
        ),
        (
            json!({ "criteria": from_shop, "action": {} }),
            ReadOnlyWhy::Action,
        ),
        (
            json!({ "criteria": { "query": "from:shop OR older_than:2d" }, "action": { "addLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::Search,
        ),
        (
            json!({ "criteria": { "from": "shop OR store" }, "action": { "addLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::Search,
        ),
        (
            json!({ "criteria": { "size": 5000, "sizeComparison": "larger" }, "action": { "addLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::Search,
        ),
        (
            json!({ "criteria": { "query": "larger:10M" }, "action": { "addLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::Search,
        ),
        (
            json!({ "criteria": { "query": "{from:\"shop\"} subject:\"x\"" }, "action": { "addLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::Search,
        ),
        (
            json!({
                "criteria": { "subject": "Invoice", "query": "{from:\"a\" from:\"b\"}" },
                "action": { "addLabelIds": ["STARRED"] },
            }),
            ReadOnlyWhy::Combined,
        ),
        (
            json!({
                "criteria": { "from": "shop", "negatedQuery": "subject:\"a\" subject:\"b\"" },
                "action": { "addLabelIds": ["STARRED"] },
            }),
            ReadOnlyWhy::Search,
        ),
        (
            json!({ "criteria": { "sentTo": "x" }, "action": { "addLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::Condition,
        ),
        (
            json!({ "criteria": { "excludeChats": true }, "action": { "addLabelIds": ["STARRED"] } }),
            ReadOnlyWhy::NoConditions,
        ),
    ];
    for (filter, why) in cases {
        assert_eq!(parse(&listed(&filter), &context()), Err(why), "{filter}");
    }
}

#[test]
fn only_searches_that_the_templates_give_are_rules() {
    let filter = |query: &str| json!({ "criteria": { "query": query }, "action": { "addLabelIds": ["STARRED"] } });
    for query in [
        "from:a OR older_than:2d",
        "from:a",
        "from:\"a\"  subject:\"b\"",
        "from:\"a\" OR subject:\"b\"",
        "(from:\"a\" subject:\"b\")",
        "from:\"\"",
        "--from:\"a\"",
        "has:attachments",
        "larger:1000",
        "is:unread",
    ] {
        assert_eq!(
            parse(&filter(query), &context()),
            Err(ReadOnlyWhy::Search),
            "{query}"
        );
    }
    assert_eq!(
        parse(&filter("from:\"a\""), &context()),
        Ok(rule(true, vec![from("a")], vec![RuleAction::Star]))
    );
}

#[test]
fn each_imported_filter_renders_back_to_the_same_canonical_filter() {
    let filters = [
        json!({
            "id": "1",
            "criteria": { "from": "billing@shop.example", "excludeChats": false },
            "action": { "addLabelIds": ["Label_7"], "removeLabelIds": ["INBOX"] },
        }),
        json!({
            "id": "2",
            "criteria": { "subject": "Invoice", "hasAttachment": true },
            "action": { "addLabelIds": ["STARRED", "Label_8"] },
        }),
        json!({
            "id": "3",
            "criteria": { "query": "{from:\"a@one.example\" from:\"b@two.example\"}" },
            "action": { "removeLabelIds": ["UNREAD", "INBOX"] },
        }),
        json!({
            "id": "4",
            "criteria": { "size": 10_485_760, "sizeComparison": "larger", "hasAttachment": false },
            "action": { "addLabelIds": ["TRASH"] },
        }),
        json!({
            "id": "5",
            "criteria": { "query": "list:\"news.example\" -\"unsubscribe\"" },
            "action": { "removeLabelIds": ["INBOX"] },
        }),
        // A search that the fields can hold means the same as the fields.
        json!({
            "id": "7",
            "criteria": { "query": "from:\"shop\"" },
            "action": { "addLabelIds": ["STARRED"] },
        }),
        json!({
            "id": "8",
            "criteria": { "query": "{subject:\"Invoice\"}" },
            "action": { "addLabelIds": ["STARRED"] },
        }),
        json!({
            "id": "9",
            "criteria": { "to": "team", "query": "to:\"x\"" },
            "action": { "addLabelIds": ["STARRED"] },
        }),
        // A negated search of one term is the negated condition.
        json!({
            "id": "6",
            "criteria": { "from": "shop", "negatedQuery": "subject:\"sale\"" },
            "action": { "addLabelIds": ["STARRED"] },
        }),
    ];
    for filter in filters {
        let rule = parse(&filter, &context()).unwrap_or_else(|why| panic!("{filter}: {why:?}"));
        let rendered = render(&rule, &context()).unwrap();
        assert_eq!(canonical(&rendered), canonical(&filter), "{filter}");
    }
    let negated = parse(
        &json!({
            "criteria": { "from": "shop", "negatedQuery": "subject:\"sale\"" },
            "action": { "addLabelIds": ["STARRED"] },
        }),
        &context(),
    )
    .unwrap();
    assert_eq!(negated.conditions, vec![from("shop"), not(subject("sale"))]);
    assert!(negated.match_all);
}

#[test]
fn canonical_keeps_what_a_filter_does() {
    assert_eq!(
        canonical(&json!({
            "id": "ANe1Bmj",
            "criteria": { "from": "shop", "excludeChats": true, "to": "", "hasAttachment": false },
            "action": { "removeLabelIds": ["UNREAD", "INBOX"], "addLabelIds": [] },
        })),
        json!({
            "criteria": { "from": "shop" },
            "action": { "removeLabelIds": ["INBOX", "UNREAD"] },
        })
    );
}

#[test]
fn a_filter_from_gmail_gets_a_name_from_its_first_condition() {
    let named =
        |conditions: Vec<RuleCondition>| rule(true, conditions, vec![RuleAction::Star]).name;
    assert_eq!(
        named(vec![from_is("billing@shop.example")]),
        "From billing@shop.example"
    );
    assert_eq!(
        named(vec![subject("Invoice"), from("shop")]),
        "Subject “Invoice”"
    );
    assert_eq!(
        named(vec![size(RuleOp::Over, "5120")]),
        "Size over 5,120 KB"
    );
    assert_eq!(
        named(vec![size(RuleOp::Under, "1048576")]),
        "Size under 1,048,576 KB"
    );
    assert_eq!(named(vec![size(RuleOp::Under, "100")]), "Size under 100 KB");
    assert_eq!(named(vec![attachments()]), "With attachments");
    assert_eq!(named(vec![not(from("shop"))]), "Not from shop");
}

#[test]
fn the_context_comes_from_the_accounts_labels_and_folders() {
    let conn = testutil::conn();
    testutil::seed_account(&conn);
    conn.execute_batch(
        "INSERT INTO folders (id, account_id, path, role) VALUES (2, 1, 'Receipts', NULL);
         INSERT INTO labels (id, name, keyword) VALUES (30, 'Receipts', 'receipts');
         INSERT INTO gmail_labels (account_id, provider_id, name, kind, folder_id, local_label_id)
           VALUES (1, 'Label_7', 'Receipts', 'user', 2, 30),
                  (1, 'INBOX', 'INBOX', 'system', 1, NULL);",
    )
    .unwrap();
    let loaded = Context::load(&conn, 1).unwrap();
    assert_eq!(loaded.account_id, 1);
    assert_eq!(
        loaded.labels,
        vec![UserLabel {
            id: "Label_7".into(),
            folder: Some(2),
            label: Some(30),
        }]
    );
    assert_eq!(
        loaded.roles,
        HashMap::from([(1, Some("inbox".to_owned())), (2, None)])
    );
}

#[test]
fn the_editor_tells_where_gmail_matches_differently() {
    assert_eq!(note(&from("shop")), Some(SyncNote::Words));
    assert_eq!(note(&from_is("billing@shop.example")), None);
    assert_eq!(
        note(&condition(RuleField::ToOrCc, RuleOp::Contains, "team")),
        Some(SyncNote::Bcc)
    );
    assert_eq!(
        note(&condition(RuleField::Cc, RuleOp::Contains, "boss")),
        Some(SyncNote::Words)
    );
    assert_eq!(note(&subject("Invoice")), Some(SyncNote::Words));
    assert_eq!(
        note(&condition(RuleField::Body, RuleOp::Contains, "sale")),
        Some(SyncNote::WholeMessage)
    );
    assert_eq!(note(&attachments()), Some(SyncNote::Attachments));
    assert_eq!(note(&size(RuleOp::Over, "10")), None);
    assert_eq!(
        note(&condition(RuleField::MailingList, RuleOp::Contains, "news")),
        None
    );
    let mut stops = rule(true, vec![from("shop")], vec![RuleAction::Star]);
    assert_eq!(notes(&stops), vec![SyncNote::Name]);
    stops.stop = true;
    assert_eq!(notes(&stops), vec![SyncNote::Name, SyncNote::Stop]);
}
