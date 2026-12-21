use super::*;
use lnbits::extension::{messaging, onchain, scheduler, utils_lightning as bolt};

pub(super) fn checkin(v: &V, public: bool) -> Res {
    let key = field(v, "ticket")?;
    tx(|t| {
        let mut o = get(O, key, Some(t))?;
        let e = get(E, field(&o, "parent")?, Some(t))?;
        if (public && (v["id"] != e["id"] || field(v, "code")? != text(&e, "scanner")))
            || (!v["id"].is_null() && v["id"] != e["id"])
        {
            return Err("Invalid scanner or event");
        }
        let time = now();
        if cancelled(&e, time) || e["deleted"] == true {
            return Err("Event canceled");
        }
        admit(&mut o)?;
        o["admittedAt"] = json!(time);
        put(O, &o, Some(t))?;
        Ok(
            json!({"status":"admitted","guest":o["details"]["name"],"wave":o["details"]["wave"],"event":e["title"]}),
        )
    })
}
fn admit(o: &mut V) -> Res<()> {
    if o["status"] != "paid" || !o["refundStatus"].is_null() {
        return Err("Unpaid, canceled or already used");
    }
    o["status"] = json!("admitted");
    Ok(())
}
#[test]
fn admission_is_single_use() {
    let mut o = json!({"status":"pending"});
    assert!(admit(&mut o).is_err());
    o["status"] = json!("paid");
    admit(&mut o).unwrap();
    assert!(admit(&mut o).is_err());
}

pub(super) fn ensure_schedule() -> Res<()> {
    let list = scheduler::list_schedules(&scheduler::ListRequest {
        scope: "user".into(),
        limit: 100,
        offset: 0,
    });
    let jobs: Vec<V> =
        serde_json::from_str(&list.schedules_json).map_err(|_| "Invalid schedule list")?;
    if jobs.iter().any(|j| j["handler"] == "recover") {
        return Ok(());
    }
    scheduler::set_schedule(&scheduler::Settings {
        id: None,
        handler: "recover".into(),
        cron_expression: "* * * * *".into(),
        timezone: "UTC".into(),
        payload_json: "{}".into(),
        enabled: true,
        scope: "user".into(),
    });
    Ok(())
}
pub(super) fn recover(_: V) -> Res {
    let pending = json!({"state":"pending"});
    let (_, total) = rows(O, pending.clone(), 0, 1)?;
    if total == 0 {
        return Ok(json!({"checked":0}));
    }
    let offset = (now() / 60 % total.div_ceil(6)) * 6;
    let (page, _) = rows(O, pending, offset as u32, 6)?;
    for o in &page {
        // Stored status can remain pending past expiry until the wallet
        // checks with its funding source. Only a definitive failure releases it.
        if text(o, "provider").is_empty() && now() >= num(o, "created").saturating_add(900) {
            h::refresh_payment(&h::RefreshPaymentRequest {
                wallet_id: field(o, "wallet")?.into(),
                checking_id: field(o, "hash")?.into(),
            });
        }
        sync(o)?;
    }
    Ok(json!({"checked":page.len()}))
}
fn checkable(o: &V) -> bool {
    o["status"] == "pending" || (o["status"] == "expired" && o["provider"] == "onchain")
}
pub(super) fn refresh(key: &str) -> Res {
    let o = get(O, key, None)?;
    if !checkable(&o) {
        return Err("Not a pending reservation");
    }
    if o["provider"] != "onchain" {
        h::refresh_payment(&h::RefreshPaymentRequest {
            wallet_id: field(&o, "wallet")?.into(),
            checking_id: field(&o, "hash")?.into(),
        });
    }
    sync(&o)?;
    Ok(owner_view(get(O, key, None)?))
}
fn expire(o: &V) -> Res<()> {
    tx(|t| {
        let key = field(o, "id")?;
        let mut current = get(O, key, Some(t))?;
        if current != *o || current["status"] != "pending" {
            return Ok(());
        }
        let mut e = get(E, field(o, "parent")?, Some(t))?;
        let w = wave_mut(&mut e, field(o, "wave")?)?;
        w["remaining"] = json!(num(w, "remaining") + 1);
        e["remaining"] = json!(num(&e, "remaining") + 1);
        current["status"] = json!("expired");
        put(E, &e, Some(t))?;
        put(O, &current, Some(t))
    })
}
fn unpaid_after_deadline(o: &V, checked_at: u64, received: u64) -> bool {
    o["status"] == "pending"
        && o["depositSeen"] != true
        && received == 0
        && checked_at >= num(o, "created").saturating_add(86_400)
}
#[test]
fn only_an_empty_scan_after_the_deadline_releases_a_reservation() {
    let mut o = json!({"status":"pending","created":100});
    assert!(!unpaid_after_deadline(&o, 86_499, 0));
    assert!(unpaid_after_deadline(&o, 86_500, 0));
    assert!(!unpaid_after_deadline(&o, 86_500, 1));
    o["depositSeen"] = json!(true);
    assert!(!unpaid_after_deadline(&o, 86_500, 0));
}
fn sync(o: &V) -> Res<()> {
    if !checkable(o) {
        return Ok(());
    }
    let key = field(o, "id")?;
    if o["provider"] == "onchain" {
        let s = onchain::payment_status(&onchain::StatusRequest {
            wallet_id: field(o, "wallet")?.into(),
            source_id: field(o, "parent")?.into(),
            checkout_id: key.into(),
            address: field(o, "address")?.into(),
            status_token: Some(field(o, "statusToken")?.into()),
        });
        if chain_paid(o, s.confirmed_sat, s.received_sat) {
            fulfill(key)?;
        } else if unpaid_after_deadline(o, s.checked_at, s.received_sat) {
            expire(o)?;
        } else if (s.received_sat > 0 || o["depositSeen"] == true)
            && (num(o, "received") != s.received_sat || num(o, "confirmed") != s.confirmed_sat)
        {
            // A replacement may remove a previously seen transaction. Hold
            // the seat for review and never offer the full charge again.
            change(O, key, |current| {
                if current == o {
                    current["depositSeen"] = json!(true);
                    current["received"] = json!(s.received_sat);
                    current["confirmed"] = json!(s.confirmed_sat);
                }
                Ok(())
            })?;
        }
    } else {
        let s = h::invoice_status(&h::InvoiceStatusRequest {
            payment_hash: field(o, "hash")?.into(),
            source_id: key.into(),
        });
        if s.paid
            && !s.failed
            && !s.pending
            && s.amount_msat > 0
            && s.amount_msat as u64 == num(o, "msat")
        {
            fulfill(key)?;
        } else if s.failed && !s.paid && !s.pending {
            expire(o)?;
        }
    }
    Ok(())
}
fn chain_paid(o: &V, confirmed: u64, received: u64) -> bool {
    let n = num(o, "amount");
    n > 0 && (confirmed >= n || (o["zeroConf"] == true && received >= n))
}
#[test]
fn a_partial_or_unconfirmed_deposit_is_not_a_ticket() {
    let mut o = json!({"amount":100});
    assert!(!chain_paid(&o, 99, 120));
    assert!(chain_paid(&o, 100, 100));
    o["zeroConf"] = json!(true);
    assert!(!chain_paid(&o, 0, 99));
    assert!(chain_paid(&o, 0, 100));
}
pub(super) fn receipt(v: V) -> Res {
    let key = field(&v, "id")?;
    sync(&get(O, key, None)?)?;
    let o = get(O, key, None)?;
    let e = get(E, field(&o, "parent")?, None)?;
    let mut out = json!({"amount":o["amount"],"status":o["status"],"title":e["title"],"refundStatus":o["refundStatus"]});
    if cancelled(&e, now()) {
        out["status"] = json!("canceled");
    } else if o["status"] == "paid" || o["status"] == "admitted" {
        out["ticket"] = json!(key);
        out["guest"] = o["details"]["name"].clone();
        out["wave"] = o["details"]["wave"].clone();
        out["image"] = o["image"].clone();
    } else if o["depositSeen"] == true && checkable(&o) {
        out["received"] = o["received"].clone();
        out["confirmed"] = o["confirmed"].clone();
    } else if o["status"] == "pending" {
        out["pr"] = o["pr"].clone();
    }
    Ok(out)
}
pub(super) fn settle(event: V) -> Res {
    let key = field(&event["extra"], "source_id")?;
    let o = get(O, key, None)?;
    if !matches(&o, &event) {
        return Err("Unrelated payment");
    }
    fulfill(key)?;
    notify(key, false)
}
fn fulfill(key: &str) -> Res<()> {
    tx(|t| {
        let mut o = get(O, key, Some(t))?;
        if o["status"] != "pending" && o["status"] != "expired" {
            return Ok(());
        }
        let mut e = get(E, field(&o, "parent")?, Some(t))?;
        let time = now();
        if cancelled(&e, time) {
            e["cancelled"] = json!(true);
        }
        if o["status"] == "expired" {
            // The slot may have been resold. Do not mint another ticket.
            o["status"] = json!("late payment");
        } else {
            o["status"] = json!("paid");
            e["sold"] = json!(num(&e, "sold") + 1);
        }
        o["settled"] = json!(time);
        put(E, &e, Some(t))?;
        put(O, &o, Some(t))
    })
}
pub(super) fn notify(key: &str, manual: bool) -> Res {
    let o = get(O, key, None)?;
    let e = get(E, field(&o, "parent")?, None)?;
    if !matches!(text(&o, "status"), "paid" | "admitted") || cancelled(&e, now()) {
        return Err("Ticket unavailable");
    }
    let subject = if text(&e, "subject").is_empty() {
        format!("Your ticket for {}", text(&e, "title"))
    } else {
        text(&e, "subject").into()
    };
    let message = format!(
        "{}\n{}\n{}/ext/ticketdesk/r/{key}",
        text(&e, "title"),
        text(&e, "message"),
        field(&e, "origin")?
    );
    for channel in ["email", "nostr"] {
        if e[channel] != true || (channel == "nostr" && text(&o["details"], "npub").is_empty()) {
            continue;
        }
        let state = format!("{channel}Status");
        let claimed = tx(|t| {
            let mut current = get(O, key, Some(t))?;
            if !current[&state].is_null() && (!manual || current[&state] == "sending") {
                return Ok(false);
            }
            current[&state] = json!("sending");
            put(O, &current, Some(t))?;
            Ok(true)
        })?;
        if !claimed {
            continue;
        }
        let sent = if channel == "email" {
            messaging::send_email(&messaging::Email {
                to: vec![field(&o["details"], "email")?.into()],
                subject: subject.clone(),
                message: message.clone(),
            })
        } else {
            messaging::send_nostr_dm(&messaging::NostrDm {
                npub: field(&o["details"], "npub")?.into(),
                message: message.clone(),
            })
        };
        change(O, key, |current| {
            current[&state] = if sent.success {
                json!("accepted")
            } else {
                json!(sent.error.unwrap_or_else(|| "unknown".into()))
            };
            Ok(())
        })?;
    }
    Ok(owner_view(get(O, key, None)?))
}

pub(super) fn ready_for_refund(o: &V) -> bool {
    let msat = num(o, "msat");
    o["status"] == "paid"
        && text(o, "provider").is_empty()
        && o["refundStatus"].is_null()
        && o["automaticState"].is_null()
        && !text(&o["details"], "refund").is_empty()
        && !text(o, "hash").is_empty()
        && msat >= 1000
        && msat.is_multiple_of(1000)
        && msat / 1000 <= num(o, "autoLimit")
}
fn allowed(o: &V, e: &V) -> bool {
    o["wallet"] == e["wallet"] && num(o, "msat") / 1000 <= num(e, "autoLimit")
}
#[test]
fn automatic_refunds_require_two_limits_and_an_unused_lightning_ticket() {
    let o = json!({"status":"paid","msat":10000,"wallet":"w","hash":"invoice","autoLimit":10,"details":{"refund":"test@example.org"}});
    let e = json!({"wallet":"w","autoLimit":10});
    assert!(ready_for_refund(&o) && allowed(&o, &e));
    assert!(!allowed(&o, &json!({"wallet":"w","autoLimit":9})));
    assert!(!allowed(&o, &json!({"wallet":"other","autoLimit":10})));
    for (field, val) in [
        ("msat", json!(0)),
        ("msat", json!(1001)),
        ("autoLimit", json!(9)),
        ("details", V::Null),
        ("provider", json!("stripe")),
        ("provider", json!("onchain")),
        ("status", json!("admitted")),
        ("refundStatus", json!("pending")),
        ("automaticState", json!("resolving")),
    ] {
        let mut bad = o.clone();
        bad[field] = val;
        assert!(!ready_for_refund(&bad));
    }
}
pub(super) fn scheduled(v: V) -> Res {
    // At most one refund per run. Never re-enqueue an interrupted transfer.
    let filter = json!({"automatic":"ready"});
    let (_, total) = rows(O, filter.clone(), 0, 1)?;
    if total > 0 {
        let offset = (now() / 60 % total.div_ceil(6)) * 6;
        let (page, _) = rows(O, filter, offset as u32, 6)?;
        for o in page {
            let e = get(E, field(&o, "parent")?, None)?;
            if !cancelled(&e, now()) || !allowed(&o, &e) || !ready_for_refund(&o) {
                continue;
            }
            let key = field(&o, "id")?;
            change(O, key, |current| {
                if !ready_for_refund(current) {
                    return Err("Refund has already been handled");
                }
                current["automaticState"] = json!("resolving");
                Ok(())
            })?;
            let result = refund(key, true);
            change(O, key, |current| {
                current["automaticState"] = json!(match result {
                    Ok(_) => "completed",
                    Err(msg) => msg,
                });
                Ok(())
            })?;
            break;
        }
    }
    recover(v)
}

fn refundable(o: &V, e: &V) -> bool {
    (o["status"] == "late payment"
        || (cancelled(e, now()) && matches!(text(o, "status"), "paid" | "admitted")))
        && num(o, "msat") >= 1000
        && o["refundStatus"].is_null()
}
pub(super) fn refund(key: &str, automatic: bool) -> Res {
    let o = get(O, key, None)?;
    let e = get(E, field(&o, "parent")?, None)?;
    if !refundable(&o, &e) {
        return Err("Ticket is not eligible or refund already attempted");
    }
    if automatic {
        if !allowed(&o, &e) || o["automaticState"] != "resolving" {
            return Err("Automatic refund disabled");
        }
        let status = h::invoice_status(&h::InvoiceStatusRequest {
            source_id: key.into(),
            payment_hash: field(&o, "hash")?.into(),
        });
        if !status.paid
            || status.pending
            || status.failed
            || i128::from(status.amount_msat) != i128::from(num(&o, "msat"))
        {
            return Err("Review the original payment");
        }
    }
    let sats = num(&o, "msat") / 1000;
    let wallet = field(&e, "wallet")?.to_owned();
    let fetched = h::pay_lnurl(&h::PayLnurlRequest {
        wallet_id: wallet.clone(),
        lnurl: field(&o["details"], "refund")?.into(),
        amount: sats as f64,
        currency: "sat".into(),
        comment: None,
        description: "Ticket refund".into(),
        max_sat: Some(sats),
        extra: vec![],
        fetch_only: true,
    });
    let invoice = bolt::Bolt11Request {
        bolt11: fetched
            .payment_request
            .filter(|_| fetched.ok)
            .ok_or("Refund invoice unavailable. No payment attempted")?,
    };
    let hash = bolt::invoice_payment_hash(&invoice).payment_hash;
    if hash.is_empty()
        || hash == text(&o, "hash")
        || bolt::invoice_amount_msat(&invoice).amount_msat != Some(sats * 1000)
    {
        return Err("Invalid refund invoice");
    }
    // This write is the only spend claim. Trap, timeout and unknown results
    // all leave it in place. Recovery never issues another payment.
    tx(|t| {
        let mut current = get(O, key, Some(t))?;
        let e = get(E, field(&current, "parent")?, Some(t))?;
        if automatic && (!allowed(&current, &e) || current["automaticState"] != "resolving") {
            return Err("Automatic refund disabled");
        }
        if !refundable(&current, &e) {
            return Err("Refund already claimed");
        }
        current["refundStatus"] = json!("uncertain");
        current["refundHash"] = json!(hash);
        current["refundInvoice"] = json!(invoice.bolt11);
        current["refundWallet"] = json!(wallet);
        put(O, &current, Some(t))
    })?;
    let payment = h::pay_invoice(&h::PayInvoiceRequest {
        wallet_id: wallet,
        payment_request: invoice.bolt11,
        max_sat: Some(sats),
        description: "Ticket refund".into(),
        extra: vec![("ticket_id".into(), key.into())],
    });
    let result = change(O, key, |current| {
        if current["refundStatus"] != "uncertain" {
            return Ok(());
        }
        if payment.ok
            && payment.payment_hash.as_deref() == Some(&hash)
            && payment.amount_msat == sats * 1000
        {
            current["refundChecking"] = json!(payment.checking_id);
            current["refundStatus"] = json!(payment_state(
                payment.pending,
                payment.success,
                payment.status.as_deref()
            ));
        }
        Ok(())
    })?;
    if result["refundStatus"] != "refunded" {
        return Err("Refund not confirmed. Check its status before taking any action");
    }
    Ok(owner_view(result))
}
fn payment_state(pending: bool, success: bool, status: Option<&str>) -> &'static str {
    if pending {
        "pending"
    } else if success && status == Some("success") {
        "refunded"
    } else if !success && status == Some("failed") {
        "failed"
    } else {
        "uncertain"
    }
}
#[test]
fn no_success_on_uncertain_results() {
    assert_eq!(payment_state(true, true, Some("success")), "pending");
    assert_eq!(payment_state(false, false, None), "uncertain");
    assert_eq!(payment_state(false, false, Some("failed")), "failed");
    assert_eq!(payment_state(false, true, Some("success")), "refunded");
}
pub(super) fn reconcile(key: &str) -> Res {
    let o = get(O, key, None)?;
    let hash = field(&o, "refundHash")?;
    // A hash-only refresh can also identify an incoming invoice. Never
    // infer an outgoing transfer when the original spend result was lost.
    let checking = field(&o, "refundChecking").map_err(
        |_| "No refund reference. Inspect the wallet ledger manually before taking any action",
    )?;
    let status = h::refresh_payment(&h::RefreshPaymentRequest {
        wallet_id: field(&o, "refundWallet")?.into(),
        checking_id: checking.into(),
    });
    if status.payment_hash != hash
        || status.amount_msat != num(&o, "msat") / 1000 * 1000
        || status.checking_id != checking
    {
        return Err("Refund does not match");
    }
    let updated = change(O, key, |current| {
        if current["refundStatus"] != "refunded" && current["refundHash"] == hash {
            current["refundStatus"] = json!(payment_state(
                status.pending,
                status.success,
                Some(&status.status)
            ));
        }
        Ok(())
    })?;
    Ok(owner_view(updated))
}
fn matches(o: &V, event: &V) -> bool {
    event["status"] == "success"
        && event["pending"] == false
        && event["extension"] == APP
        && event["walletId"] == o["wallet"]
        && event["paymentHash"] == o["hash"]
        && event["amount"] == o["msat"]
        && event["extra"]["source_id"] == o["id"]
        && num(o, "msat") > 0
        && !text(o, "hash").is_empty()
}
#[test]
fn settlement_is_bound_to_the_invoice() {
    let o = json!({"wallet":"w","hash":"h","id":"a","msat":1000});
    let v = json!({"walletId":"w","paymentHash":"h","extension":APP,"status":"success","amount":1000,"pending":false,"extra":{"source_id":"a"}});
    assert!(matches(&o, &v));
    for k in [
        "walletId",
        "paymentHash",
        "extension",
        "status",
        "amount",
        "pending",
        "extra",
    ] {
        let mut bad = v.clone();
        bad[k] = V::Null;
        assert!(!matches(&o, &bad))
    }
}
