use super::*;
use lnbits::extension::{onchain, utils_currencies as fx};

fn currency(s: &str) -> Res<String> {
    let c = s.to_ascii_uppercase();
    if c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err("Use SAT or a three-letter currency code");
    }
    Ok(c)
}
fn artwork(v: &V, k: &str) -> Res<String> {
    let key = text(v, k);
    if !key.is_empty() && (key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err("Invalid public asset");
    }
    Ok(key.into())
}
pub(super) fn configure(e: &mut V, v: &V) -> Res<()> {
    let mut total = 0;
    let mut remaining = 0;
    let mut closes = 0;
    let mut waves = Vec::<V>::new();
    let old = e["waves"].as_array().cloned().unwrap_or_default();
    let inputs = v["waves"].as_array().ok_or("Add a ticket wave")?;
    if !(1..=12).contains(&inputs.len()) {
        return Err("Add 1 to 12 ticket waves");
    }
    for w in inputs {
        let c = currency(field(w, "currency")?)?;
        let amount = w["price"]
            .as_f64()
            .filter(|x| *x >= 0.0 && *x <= 1e9 && (c != "SAT" || x.fract() == 0.0))
            .ok_or("Invalid ticket price")?;
        if amount > 0.0 && amount < 0.01 {
            return Err("Minimum fiat price is 0.01");
        }
        let price = (amount * 100.0).round() as u64;
        let capacity = bounded(w, "capacity", 1_000_000)?;
        let opens = num(w, "opens");
        let ends = bounded(w, "closes", 32_503_680_000)?;
        if ends <= opens {
            return Err("Invalid sales window");
        }
        let prior = old.iter().find(|p| p["id"] == w["id"]);
        let key = prior.map(|p| text(p, "id").to_owned()).unwrap_or_else(id);
        if waves.iter().any(|p| p["id"] == key) {
            return Err("Repeated wave");
        }
        let reserved = prior
            .map(|p| num(p, "capacity") - num(p, "remaining"))
            .unwrap_or(0);
        let available = capacity
            .checked_sub(reserved)
            .ok_or("Capacity below reserved seats")?;
        waves.push(json!({"id":key,"title":field(w,"title")?,"opens":opens,"closes":ends,"price":price as f64/100.0,
            "currency":c,"capacity":capacity,"remaining":available,"image":artwork(w,"image")?,
            "allowFiat":w["allowFiat"]==true,"fiatCurrency":currency(w["fiatCurrency"].as_str().unwrap_or("USD"))?}));
        total += capacity;
        remaining += available;
        closes = closes.max(ends);
    }
    if old
        .iter()
        .any(|p| p["capacity"] != p["remaining"] && !waves.iter().any(|w| w["id"] == p["id"]))
    {
        return Err("Cannot remove a wave with reservations");
    }
    let mut codes = Vec::<V>::new();
    if let Some(promos) = v["promos"].as_array() {
        if promos.len() > 50 {
            return Err("Too many promo codes");
        }
        for p in promos {
            let code = field(p, "code")?.to_uppercase();
            let percent = p["percent"]
                .as_f64()
                .filter(|n| *n > 0.0 && *n <= 100.0)
                .ok_or("Invalid discount")?;
            if code.len() > 40 || codes.iter().any(|p| p["code"] == code) {
                return Err("Invalid or repeated promo code");
            }
            codes.push(json!({"code":code,"percent":percent,"active":p["active"]!=false}));
        }
    }
    if num(v, "minimum") > total {
        return Err("Minimum exceeds capacity");
    }
    let title = field(v, "title")?;
    let subject = text(v, "subject");
    if subject.len() > 200
        || subject.chars().any(char::is_control)
        || title.len() > 140
        || title.chars().any(char::is_control)
        || text(v, "message").len() > 2000
        || text(v, "description").len() > 4000
    {
        return Err("Check event and message lengths");
    }
    let starts = num(v, "starts");
    let ends = num(v, "ends");
    if ends > 0 && ends < starts {
        return Err("Event ends before it starts");
    }
    for k in [
        "description",
        "location",
        "subject",
        "message",
        "fiat",
        "chain",
    ] {
        e[k] = json!(text(v, k));
    }
    for k in ["email", "nostr", "zeroConf"] {
        e[k] = json!(v[k] == true);
    }
    let limit = num(v, "autoLimit");
    if limit > 100_000_000 {
        return Err("Refund limit exceeds 100 million sats");
    }
    e["autoLimit"] = json!(limit);
    e["title"] = json!(title);
    e["starts"] = json!(starts);
    e["ends"] = json!(ends);
    e["banner"] = json!(artwork(v, "banner")?);
    e["minimum"] = json!(num(v, "minimum"));
    e["waves"] = json!(waves);
    e["promos"] = json!(codes);
    e["remaining"] = json!(remaining);
    e["capacity"] = json!(total);
    e["closes"] = json!(closes);
    e["revision"] = json!(id());
    Ok(())
}
pub(super) fn cancelled(e: &V, time: u64) -> bool {
    e["cancelled"] == true || (time >= num(e, "closes") && num(e, "sold") < num(e, "minimum"))
}
fn open(w: &V, time: u64) -> bool {
    num(w, "opens") <= time && time < num(w, "closes") && num(w, "remaining") > 0
}
fn active(key: &str) -> Res {
    let e = get(E, key, None)?;
    if e["active"] != true || cancelled(&e, now()) {
        return Err("Event closed or canceled");
    }
    Ok(e)
}
pub(super) fn show(v: V) -> Res {
    let e = active(field(&v, "id")?)?;
    let mut out = public(&e);
    out["onchain"] = json!(!text(&e, "chain").is_empty());
    let time = now();
    for w in out["waves"].as_array_mut().ok_or("Missing waves")? {
        w["open"] = json!(open(w, time));
    }
    Ok(out)
}

fn price(e: &V, w: &V, code: &str) -> Res<f64> {
    let mut price = w["price"].as_f64().ok_or("Price missing")?;
    if !code.is_empty() {
        let promo = e["promos"]
            .as_array()
            .and_then(|list| {
                list.iter()
                    .find(|p| p["active"] == true && p["code"] == code)
            })
            .ok_or("Invalid promo code")?;
        let percent = promo["percent"].as_f64().ok_or("Discount missing")?;
        price *= 1.0 - percent / 100.0;
    }
    let scale = if w["currency"] == "SAT" { 1.0 } else { 100.0 };
    Ok(if price == 0.0 {
        0.0
    } else {
        (price * scale).round().max(1.0) / scale
    })
}
pub(super) fn submit(v: V) -> Res {
    let event = field(&v, "id")?;
    let attempt = text(&v, "attempt");
    if (!attempt.is_empty() || v["recoverOnly"] == true)
        && (attempt.len() != 32 || !attempt.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("Invalid reservation attempt");
    }
    if v["recoverOnly"] == true {
        // After a lost response the tab can still hold the private attempt
        // ID. Return only the matching receipt, including closed events.
        let (page, _) = rows(O, json!({"attempt":attempt,"parent":event}), 0, 1)?;
        return Ok(json!({"id":page.first().map(|o|o["id"].clone())}));
    }
    let e = active(event)?;
    let time = now();
    let w = e["waves"]
        .as_array()
        .and_then(|ws| ws.iter().find(|w| w["id"] == v["wave"]))
        .ok_or("Wave unavailable or sold out")?;
    let code = text(&v, "promo").to_uppercase();
    let name = field(&v, "name")?;
    let email = field(&v, "email")?;
    let npub = text(&v, "npub");
    if name.len() > 160
        || email.len() > 254
        || email.contains(char::is_whitespace)
        || email
            .split_once('@')
            .is_none_or(|(a, b)| a.is_empty() || !b.contains('.') || b.contains('@'))
    {
        return Err("Enter a name and a valid email address");
    }
    if !npub.is_empty()
        && (!npub.starts_with("npub1")
            || npub.len() != 63
            || !npub.bytes().all(|c| c.is_ascii_alphanumeric()))
    {
        return Err("Enter a valid npub");
    }
    let method = text(&v, "method");
    if method == "onchain" && attempt.is_empty() {
        return Err("Use a private on-chain checkout attempt");
    }
    let details = json!({"name":name,"email":email,"npub":npub,"refund":text(&v,"refund"),"promo":code,"wave":w["title"]});
    if !attempt.is_empty() {
        let (matches, _) = rows(O, json!({"attempt":attempt}), 0, 1)?;
        if let Some(prior) = matches.first() {
            if prior["parent"] != e["id"]
                || prior["wave"] != w["id"]
                || prior["details"] != details
                || prior["method"] != method
            {
                return Err("Reservation changed. Review the original request first");
            }
            if prior["status"] == "issuing" {
                return Err("Checkout issuance uncertain. Contact the organizer before retrying");
            }
            return Ok(
                json!({"id":prior["id"],"amount":prior["amount"],"pr":if prior["status"]=="pending" && prior["depositSeen"]!=true{prior["pr"].clone()}else{V::Null}}),
            );
        }
    }
    if !open(w, time) {
        return Err("Sales closed or sold out");
    }
    let mut price = price(&e, w, &code)?;
    let mut c = field(w, "currency")?.to_owned();
    let amount = if c == "SAT" || price == 0.0 {
        price as u64
    } else {
        fx::fiat_to_sats(&fx::Conversion {
            currency: c.clone(),
            amount: price,
        })
        .amount_sat
    };
    if (price > 0.0 && amount == 0) || amount > 2_100_000_000_000_000 {
        return Err("Invalid price conversion");
    }
    let (wallet, provider) = match method {
        "" | "lightning" => (field(&e, "wallet")?, ""),
        "fiat" if w["allowFiat"] == true && price > 0.0 => {
            if c == "SAT" {
                c = field(w, "fiatCurrency")?.into();
                if c == "SAT" {
                    return Err("Invalid fiat currency");
                }
                price = fx::sats_to_fiat(&fx::Conversion {
                    currency: c.clone(),
                    amount: price,
                })
                .amount;
                if !price.is_finite() || price <= 0.0 {
                    return Err("Invalid fiat conversion");
                }
            }
            (field(&e, "wallet")?, field(&e, "fiat")?)
        }
        "onchain" if price > 0.0 => (field(&e, "chain")?, "onchain"),
        _ => return Err("Unsupported payment method"),
    };
    let key = id();
    let free = price == 0.0;
    let o = json!({"id":key,"attempt":attempt,"method":method,"parent":e["id"],"wallet":wallet,"provider":provider,"amount":amount,"msat":amount*1000,"created":time,"autoLimit":e["autoLimit"],"wave":w["id"],"details":details,"image":w["image"],"zeroConf":e["zeroConf"]==true,"status":if free{"paid"}else{"issuing"}});
    tx(|t| {
        let mut current = get(E, field(&e, "id")?, Some(t))?;
        if current["revision"] != e["revision"] {
            return Err("Event changed. Refresh first");
        }
        // Recheck the idempotency key under the same lock as the capacity change.
        if !attempt.is_empty()
            && h::storage_get_paginated(&h::StoragePaginatedRequest {
                table: O.into(),
                filters_json: json!({"attempt":attempt}).to_string(),
                search: String::new(),
                search_fields: vec![],
                sort_by: "id".into(),
                descending: false,
                limit: 1,
                offset: 0,
                tx_id: Some(t.into()),
            })
            .total
                > 0
        {
            return Err("Reservation already exists. Retry with the original details");
        }
        take_seat(&mut current, field(w, "id")?, now())?;
        if free {
            current["sold"] = json!(num(&current, "sold") + 1);
        }
        put(E, &current, Some(t))?;
        put(O, &o, Some(t))
    })?;
    if free {
        return Ok(json!({"id":key,"amount":0}));
    }
    let memo = field(&e, "title")?.into();
    let mut update = json!({"msat":amount*1000});
    let pr = if provider == "onchain" {
        let r = onchain::reserve_address_public(&onchain::ReservePublicRequest {
            table: O.into(),
            source_id: field(&e, "id")?.into(),
            checkout_id: key.clone(),
        });
        update["address"] = json!(r.address);
        update["statusToken"] = json!(r.status_token);
        format!(
            "bitcoin:{}?amount={}.{:08}",
            r.address,
            amount / 100000000,
            amount % 100000000
        )
    } else if !provider.is_empty() {
        let inv = h::create_fiat_invoice_public(&h::FiatInvoiceRequest {
            source_id: key.clone(),
            amount: price,
            currency: c,
            memo,
        });
        if inv.fiat_provider != provider || inv.amount_msat <= 0 {
            return Err("Unexpected fiat checkout");
        }
        update["msat"] = json!(inv.amount_msat);
        update["hash"] = json!(inv.payment_hash);
        inv.payment_request
    } else {
        let inv = h::create_invoice_public(&h::InvoicePublicRequest {
            source_id: key.clone(),
            amount: amount as f64,
            currency: "sat".into(),
            memo,
            extra: vec![],
            description_hash: None,
            unhashed_description: None,
            expiry: Some(900),
        });
        update["hash"] = json!(inv.payment_hash);
        inv.payment_request
    };
    if pr.is_empty() || (provider != "onchain" && text(&update, "hash").is_empty()) {
        return Err("Missing checkout details");
    }
    change(O, &key, |saved| {
        if saved["status"] != "issuing" {
            return Err("Checkout changed");
        }
        for k in ["msat", "hash", "statusToken", "address"] {
            saved[k] = update[k].clone();
        }
        saved["status"] = json!("pending");
        saved["pr"] = json!(pr);
        Ok(())
    })?;
    Ok(json!({"id":key,"pr":pr,"amount":amount}))
}
fn take_seat(e: &mut V, wave: &str, time: u64) -> Res<()> {
    if e["active"] != true || cancelled(e, time) {
        return Err("Closed");
    }
    let w = wave_mut(e, wave)?;
    if !open(w, time) {
        return Err("Sold out or sales closed");
    }
    w["remaining"] = json!(num(w, "remaining") - 1);
    e["remaining"] = json!(num(e, "remaining").checked_sub(1).ok_or("Sold out")?);
    Ok(())
}
pub(super) fn wave_mut<'a>(e: &'a mut V, key: &str) -> Res<&'a mut V> {
    e["waves"]
        .as_array_mut()
        .and_then(|ws| ws.iter_mut().find(|w| w["id"] == key))
        .ok_or("Missing wave")
}
#[test]
fn reservations_respect_sales_window_and_capacity() {
    let mut e = json!({"waves":[{"id":"test","remaining":1,"opens":100,"closes":200}],"remaining":1,"active":true});
    assert!(take_seat(&mut e, "test", 99).is_err());
    assert!(take_seat(&mut e, "test", 200).is_err());
    take_seat(&mut e, "test", 100).unwrap();
    assert!(take_seat(&mut e, "test", 105).is_err());
    assert_eq!(e["remaining"], 0);
}
#[test]
fn conditional_close_and_discounts() {
    let e = json!({"promos":[{"active":true,"code":"HALF","percent":50},{"active":true,"code":"FREE","percent":100}],"closes":150,"sold":2,"minimum":3});
    assert!(!cancelled(&e, 149));
    assert!(cancelled(&e, 150));
    let w = json!({"currency":"SAT","price":3});
    assert_eq!(price(&e, &w, "HALF"), Ok(2.0));
    assert_eq!(price(&e, &w, "FREE"), Ok(0.0));
    assert!(price(&e, &w, "OTHER").is_err());
}
