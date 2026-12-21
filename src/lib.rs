use lnbits::extension::host as h;
use serde_json::{Value as V, json};
wit_bindgen::generate!({path:"wasm/ticketdesk.wit",world:"ticketdesk", generate_all});
type Res<T = V> = Result<T, &'static str>;
const APP: &str = "ticketdesk";
const E: &str = "entries";
const O: &str = "orders";
fn id() -> String {
    h::random_id(&h::RandomIdRequest { prefix: "r".into() }).id
}
fn now() -> u64 {
    h::now().timestamp
}
fn text<'a>(v: &'a V, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}
fn field<'a>(v: &'a V, k: &str) -> Res<&'a str> {
    let t = text(v, k);
    if t.is_empty() || t.len() > 2000 {
        return Err("Missing or invalid field");
    }
    Ok(t)
}
fn num(v: &V, k: &str) -> u64 {
    v[k].as_u64()
        .or_else(|| text(v, k).parse().ok())
        .unwrap_or_default()
}
fn bounded(v: &V, k: &str, max: u64) -> Res<u64> {
    let n = num(v, k);
    if n == 0 || n > max {
        Err("Amount out of range")
    } else {
        Ok(n)
    }
}
fn tx<T>(f: impl FnOnce(&str) -> Res<T>) -> Res<T> {
    let t = h::storage_start_transaction();
    match f(&t.tx_id) {
        Ok(x) if h::storage_commit_transaction(&t).ok => Ok(x),
        Ok(_) => Err("Commit uncertain"),
        Err(e) => {
            h::storage_rollback_transaction(&t);
            Err(e)
        }
    }
}
fn decode(row: &V) -> Res {
    serde_json::from_str(text(row, "data_json")).map_err(|_| "Invalid record")
}
fn get(table: &str, key: &str, t: Option<&str>) -> Res {
    if key.is_empty() || key.len() > 128 {
        return Err("Invalid ID");
    }
    let r = h::storage_get(&h::StorageGetRequest {
        table: table.into(),
        id: key.into(),
        tx_id: t.map(Into::into),
    });
    decode(&serde_json::from_str(&r.data_json.ok_or("Not found")?).map_err(|_| "Invalid row")?)
}
fn put(table: &str, v: &V, t: Option<&str>) -> Res<()> {
    let mut row = json!({"id":field(v,"id")?,"wallet":text(v,"wallet"),"parent":text(v,"parent"),"provider":text(v,"provider"),"data_json":v.to_string()});
    if table == O {
        row["state"] = v["status"].clone();
        row["automatic"] = json!(if ready_for_refund(v) { "ready" } else { "" });
        row["attempt"] = json!(text(v, "attempt"));
    }
    if !h::storage_set(&h::StorageSetRequest {
        table: table.into(),
        data_json: row.to_string(),
        tx_id: t.map(Into::into),
    })
    .ok
    {
        return Err("Storage failed");
    }
    Ok(())
}
fn change(table: &str, key: &str, f: impl FnOnce(&mut V) -> Res<()>) -> Res {
    tx(|t| {
        let mut v = get(table, key, Some(t))?;
        f(&mut v)?;
        put(table, &v, Some(t))?;
        Ok(v)
    })
}
fn rows(table: &str, filter: V, offset: u32, limit: u32) -> Res<(Vec<V>, u64)> {
    let r = h::storage_get_paginated(&h::StoragePaginatedRequest {
        table: table.into(),
        filters_json: filter.to_string(),
        search: String::new(),
        search_fields: vec![],
        sort_by: "id".into(),
        descending: false,
        limit,
        offset,
        tx_id: None,
    });
    let page: Vec<V> = serde_json::from_str(&r.rows_json).map_err(|_| "Invalid list")?;
    Ok((page.iter().map(decode).collect::<Res<_>>()?, r.total))
}
fn wallet_list() -> Vec<V> {
    h::list_user_wallets(&h::WalletsRequest { wallet_type: None })
        .wallets
        .into_iter()
        .map(|w| json!({"id":w.id,"name":w.name,"type":w.wallet_type,"ready":w.receiving_ready}))
        .collect()
}
fn owner_view(mut v: V) -> V {
    for k in ["statusToken", "pr", "refundInvoice", "attempt"] {
        v.as_object_mut().unwrap().remove(k);
    }
    v
}
fn dashboard(v: V) -> Res {
    let offset = num(&v, "offset").min(1_000_000) as u32;
    let (entries, n) = rows(E, json!({}), offset, 25)?;
    let (orders, m) = rows(O, json!({}), offset, 25)?;
    let entries: Vec<_> = entries
        .into_iter()
        .filter(|e| e["deleted"] != true)
        .map(|mut e| {
            e["cancelled"] = json!(cancelled(&e, now()));
            e
        })
        .collect();
    let mut orders: Vec<_> = orders.into_iter().map(owner_view).collect();
    // The event and ticket pages have independent ordering. Keep controls
    // usable for tickets whose event is on another page.
    for o in &mut orders {
        if entries.iter().any(|e| e["id"] == o["parent"]) {
            continue;
        }
        let e = get(E, field(o, "parent")?, None)?;
        o["event"] = json!({"title":e["title"],"email":e["email"],"nostr":e["nostr"],"cancelled":cancelled(&e,now())});
    }
    Ok(
        json!({"more":n.max(m)>u64::from(offset)+25,"entries":entries,"orders":orders,"wallets":wallet_list(),"providers":h::list_fiat_providers().providers}),
    )
}
fn manage(v: V) -> Res {
    match text(&v, "action") {
        "create" | "edit" => {
            let origin = field(&v, "origin")?;
            let url = url::Url::parse(origin).map_err(|_| "Invalid origin")?;
            if url.origin().ascii_serialization() != origin
                || !(url.scheme() == "https"
                    || url.scheme() == "http"
                        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
            {
                return Err("Use the LNbits HTTPS origin");
            }
            let wallets = wallet_list();
            if !wallets
                .iter()
                .any(|w| w["id"] == v["wallet"] && w["type"] == "lightning")
            {
                return Err("Select an owned Lightning wallet");
            }
            let chain = text(&v, "chain");
            if !chain.is_empty()
                && !wallets
                    .iter()
                    .any(|w| w["id"] == chain && w["type"] == "onchain" && w["ready"] == true)
            {
                return Err("Select a receiving-ready on-chain wallet");
            }
            if !text(&v, "fiat").is_empty()
                && !h::list_fiat_providers()
                    .providers
                    .contains(&text(&v, "fiat").to_owned())
            {
                return Err("Choose an enabled fiat provider");
            }
            if v["action"] == "edit" {
                return change(E, field(&v, "id")?, |e| {
                    if e["wallet"] != v["wallet"]
                        || e["revision"] != v["revision"]
                        || cancelled(e, now())
                    {
                        return Err("Cannot edit this event");
                    }
                    configure(e, &v)
                });
            }
            let mut e = json!({"id":id(),"wallet":v["wallet"],"origin":origin,"created":now(),"sold":0,"active":true,"scanner":format!("{}{}",id(),id())});
            configure(&mut e, &v)?;
            ensure_schedule()?;
            put(E, &e, None)?;
            Ok(e)
        }
        "toggle" | "cancel" | "delete" | "rotate" | "stopRefunds" => {
            change(E, field(&v, "id")?, |e| {
                if e["revision"] != v["revision"] || e["deleted"] == true {
                    return Err("Refresh the event");
                }
                match text(&v, "action") {
                    "stopRefunds" => e["autoLimit"] = json!(0),
                    "delete" => {
                        if num(e, "capacity") != num(e, "remaining") {
                            return Err(
                                "Cancel events with reservations to preserve the payment history",
                            );
                        }
                        e["deleted"] = json!(true);
                        e["active"] = json!(false);
                    }
                    "cancel" => {
                        e["cancelled"] = json!(true);
                        e["active"] = json!(false);
                    }
                    "rotate" => e["scanner"] = json!(format!("{}{}", id(), id())),
                    _ => e["active"] = json!(!cancelled(e, now()) && e["active"] != true),
                }
                e["revision"] = json!(id());
                Ok(())
            })
        }
        "checkin" => checkin(&v, false),
        "recover" => recover(v),
        "refresh" | "release" => refresh(field(&v, "ticket")?),
        "refund" => refund(field(&v, "ticket")?, false),
        "reconcile" => reconcile(field(&v, "ticket")?),
        "notify" => notify(field(&v, "ticket")?, true),
        _ => Err("Unknown operation"),
    }
}
fn public(e: &V) -> V {
    let mut out = json!({});
    for k in [
        "title",
        "description",
        "waves",
        "remaining",
        "starts",
        "ends",
        "location",
        "banner",
        "minimum",
        "email",
        "nostr",
        "fiat",
        "zeroConf",
    ] {
        if !e[k].is_null() {
            out[k] = e[k].clone();
        }
    }
    out
}
struct Port;
fn run(raw: String, f: fn(V) -> Res, lnurl: bool) -> String {
    let result = serde_json::from_str(&raw)
        .map_err(|_| "Invalid JSON")
        .and_then(f);
    let (status, body) = match result {
        Ok(x) => (200, x),
        Err(reason) if lnurl => (200, json!({"status":"ERROR","reason":reason})),
        Err(reason) => (400, json!({"detail":reason})),
    };
    json!({"status":status,"headers":{"cache-control":"private, no-store"},"body":body}).to_string()
}
impl Guest for Port {
    fn scan(s: String) -> String {
        run(s, |v| checkin(&v, true), false)
    }
    fn recover(s: String) -> String {
        run(s, scheduled, false)
    }
    fn manage(s: String) -> String {
        run(s, manage, false)
    }
    fn dashboard(s: String) -> String {
        run(s, dashboard, false)
    }
    fn show(s: String) -> String {
        run(s, show, false)
    }
    fn submit(s: String) -> String {
        run(s, submit, false)
    }
    fn receipt(s: String) -> String {
        run(s, receipt, false)
    }
    fn settle(s: String) -> String {
        run(s, settle, false)
    }
}
export!(Port);
#[test]
fn public_data_omits_keys() {
    let row = json!({"title":"shop","secret":"redact","k1":"redact","wallet":"redact","access":"redact","privateKey":"redact"});
    assert_eq!(public(&row), json!({"title":"shop"}));
}
#[test]
fn rejects_bad_amounts() {
    for x in [
        json!({"n":-1}),
        json!({"n":0}),
        json!({"n":"NaN"}),
        json!({"n":101}),
    ] {
        assert!(bounded(&x, "n", 100).is_err())
    }
    assert_eq!(bounded(&json!({"n":"100"}), "n", 100), Ok(100));
}

mod booking;
mod settlement;
use booking::*;
use settlement::*;
