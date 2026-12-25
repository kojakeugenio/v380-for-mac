//! Camera settings over the local V380 protocol: a fixed list of names, each checked before it is sent.
//! Property and action numbers come from the V380 Pro app's own Protocol table.
use crate::util::*;
use crate::v380::{flag, Session, ABILITY, ACTION, OK};
use serde_json::{json, Map, Value};

const GET: u32 = 0x30300;
const SET: u32 = 0x30302;
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Clone, Copy)]
enum Check {
    ReadOnly,
    Switch,
    Range(i64, i64),
    OneOf(&'static [i64]),
    AlarmSchedule,
    AlarmArea,
    LightSchedule,
    Calibration,
    Patrol,
}
use Check::*;

const SETTINGS: &[(&str, u64, Check)] = &[
    ("firmware", 0x10101, ReadOnly),
    ("hardware", 0x10103, ReadOnly),
    ("model", 0x10104, ReadOnly),
    ("sd_status", 0x20100, ReadOnly),
    ("sd_capacity", 0x20101, ReadOnly),
    ("record_mode", 0x20103, OneOf(&[0, 1, 2, 3])),
    ("record_quality", 0x20104, OneOf(&[1, 2, 3])),
    ("record_audio", 0x20105, Switch),
    ("record_loop", 0x20106, Switch),
    ("timezone", 0x30100, ReadOnly),
    ("time", 0x30102, ReadOnly),
    ("ip", 0x40100, ReadOnly),
    ("signal", 0x40102, ReadOnly),
    ("wifi", 0x40104, ReadOnly),
    ("light", 0x50100, OneOf(&[0, 1, 2])),
    ("light_sensitivity", 0x50103, OneOf(&[1, 2, 3])),
    ("light_schedule", 0x50104, LightSchedule),
    ("positions", 0x60100, ReadOnly),
    ("patrol", 0x60101, Patrol),
    ("calibration", 0x60102, Calibration),
    ("speed_h", 0x60103, Range(1, 10)),
    ("speed_v", 0x60104, Range(1, 10)),
    ("tracking", 0x60105, Switch),
    ("mic_volume", 0x70100, Range(1, 100)),
    ("volume", 0x70101, Range(1, 100)),
    ("voice_prompt", 0x70103, Switch),
    ("audio_format", 0x70104, OneOf(&[1, 2, 4, 8, 16])),
    ("night_vision", 0x80105, OneOf(&[0, 1, 2])),
    ("anti_flicker", 0x80106, OneOf(&[0, 1, 2])),
    ("alarm", 0xA0100, Switch),
    ("alarm_sound", 0xA0101, Switch),
    ("motion", 0xA0104, Switch),
    ("alarm_schedule", 0xA0105, AlarmSchedule),
    ("alarm_area", 0xA0106, AlarmArea),
    ("onvif", 0xF0100, Switch),
    ("rtsp_audio", 0xF0101, Switch),
];

fn incomplete() -> Fail {
    bad("That setting is incomplete.")
}
fn number(v: &Value, low: i64, high: i64) -> Res<i64> {
    v.as_i64()
        .filter(|n| (low..=high).contains(n))
        .ok_or_else(|| bad(format!("Choose a value from {low} to {high}.")))
}
fn switch(v: &Value) -> Res<bool> {
    v.as_bool().ok_or_else(|| bad("Choose on or off."))
}
/// HH:MM from the page becomes HH:MM:00 for the camera.
fn clock(v: &Value) -> Res<String> {
    let s = v.as_str().unwrap_or("");
    let b = s.as_bytes();
    let good = b.len() == 5
        && b[2] == b':'
        && [0, 1, 3, 4].iter().all(|&i| b[i].is_ascii_digit())
        && s[..2].parse::<u8>().is_ok_and(|h| h < 24)
        && s[3..].parse::<u8>().is_ok_and(|m| m < 60);
    if good {
        Ok(format!("{s}:00"))
    } else {
        Err(bad("Enter a time as HH:MM."))
    }
}
fn items(v: &Value, limit: usize) -> Res<&Vec<Value>> {
    v.as_array()
        .filter(|a| a.len() <= limit)
        .ok_or_else(|| bad(format!("Choose up to {limit} entries.")))
}
fn period(v: &Value) -> Res<(String, String)> {
    let (start, end) = (clock(&v["start"])?, clock(&v["end"])?);
    if start >= end {
        return Err(bad("The end time must be after the start time."));
    }
    Ok((start, end))
}

fn patrol(value: &Value, now: &Value) -> Res<Value> {
    if value.get("route").is_none() && value.get("guard").is_none() {
        return Err(incomplete());
    }
    let total = now["ptz_position_total_cnt"]
        .as_i64()
        .ok_or_else(incomplete)?;
    let mut out = now.clone();
    if let Some(route) = value.get("route") {
        let limit = now["ptz_cruise_route_position_max"].as_u64().unwrap_or(6) as usize;
        let stops = items(&route["stops"], limit)?
            .iter()
            .map(|i| number(i, 0, total - 1))
            .collect::<Res<Vec<_>>>()?;
        let on = switch(&route["on"])?;
        if on && stops.len() < 2 {
            return Err(bad("Add at least two saved positions to the route."));
        }
        if stops.windows(2).any(|w| w[0] == w[1]) {
            return Err(bad("The same position cannot follow itself."));
        }
        let stay = number(&route["minutes"], 1, 720)? * 60;
        let (start, end) = period(route)?;
        out["ptz_auto_enable"] = json!(on);
        out["ptz_auto_route_cnt"] = json!(!stops.is_empty() as i32);
        out["ptz_auto_route_info"] = if stops.is_empty() {
            json!([])
        } else {
            json!([{
            "s_time": start, "e_time": end, "pos_cnt": stops.len(),
            "auto_position": stops.iter().map(|i| json!({"id": i, "stay_sec": stay})).collect::<Vec<_>>()}])
        };
    }
    if let Some(guard) = value.get("guard") {
        let mut times = vec![];
        for g in items(&guard["times"], total as usize)? {
            let (s, e) = period(g)?;
            times.push((number(&g["id"], 0, total - 1)?, s, e));
        }
        let on = switch(&guard["on"])?;
        if on && times.is_empty() {
            return Err(bad("Add a time for at least one position."));
        }
        let mut ordered = times.clone();
        ordered.sort_by(|a, b| a.1.cmp(&b.1));
        if ordered.windows(2).any(|w| w[0].2 > w[1].1) {
            return Err(bad("The position times overlap."));
        }
        out["ptz_timer_enable"] = json!(on);
        out["ptz_timer_cnt"] = json!(times.len());
        out["ptz_timer_schedule"] = times
            .iter()
            .map(|(i, s, e)| json!({"id": i, "s_time": s, "e_time": e}))
            .collect();
    }
    Ok(out)
}

/// Check the page's value against the camera's current one and build what the camera expects.
fn build(check: Check, value: &Value, now: &Value) -> Res<Value> {
    Ok(match check {
        ReadOnly => return Err(bad("That setting cannot be changed.")),
        Switch => json!(switch(value)?),
        Range(low, high) => json!(number(value, low, high)?),
        OneOf(allowed) => json!(value
            .as_i64()
            .filter(|v| allowed.contains(v))
            .ok_or_else(|| bad("That option is not available."))?),
        AlarmSchedule => {
            let mut out = Map::new();
            for day in DAYS {
                let sche = items(value.get(day).ok_or_else(incomplete)?, 5)?
                    .iter()
                    .map(|p| {
                        let (s, e) = period(p)?;
                        Ok(json!({"enable": true, "mode": 1, "s_time": s, "e_time": e}))
                    })
                    .collect::<Res<Vec<_>>>()?;
                out.insert(day.into(), json!({"cnt": sche.len(), "sche": sche}));
            }
            Value::Object(out)
        }
        AlarmArea => {
            let cells = now["alarm_area_row_cnt"].as_u64().unwrap_or(0)
                * now["alarm_area_line_cnt"].as_u64().unwrap_or(0);
            let list = value
                .as_array()
                .filter(|a| {
                    a.len() as u64 == cells && a.iter().all(|v| matches!(v.as_i64(), Some(0 | 1)))
                })
                .ok_or_else(|| bad("The alarm area does not match this camera."))?;
            let mut out = now.clone();
            out["alarm_area"] = json!(list);
            out
        }
        LightSchedule => {
            // Lights normally run overnight, so this period may cross midnight.
            let (on, start, end) = (
                switch(&value["on"])?,
                clock(&value["start"])?,
                clock(&value["end"])?,
            );
            if start == end {
                return Err(bad("The start and end times must differ."));
            }
            let mut out = now.clone();
            out["total"] = json!(1);
            out["time_schedule"] = json!([{"enable": on as i32, "s_time": start, "e_time": end}]);
            out
        }
        Calibration => json!({"enable": switch(&value["on"])?, "timespot": clock(&value["at"])?}),
        Patrol => patrol(value, now)?,
    })
}

pub fn read(session: &Session, names: &[&str]) -> Res<Map<String, Value>> {
    let wanted: Vec<u64> = SETTINGS
        .iter()
        .filter(|s| names.is_empty() || names.contains(&s.0))
        .map(|s| s.1)
        .collect();
    let mut out = Map::new();
    for some in wanted.chunks(12) {
        let message = session.request(GET, json!({"dplist": some}))?;
        for item in message["data"]["dplist_result"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let name = SETTINGS.iter().find(|s| item["dpid"].as_u64() == Some(s.1));
            if let (Some(s), Some(v), OK) =
                (name, item.get("value"), item["code"].as_i64().unwrap_or(OK))
            {
                out.insert(s.0.into(), v.clone());
            }
        }
    }
    Ok(out)
}

pub fn overview(session: &Session) -> Res<Map<String, Value>> {
    let mut values = read(session, &[])?;
    let ability = session.request(ABILITY, json!({}))?;
    let formats: Vec<i64> = [1, 2, 4, 8, 16]
        .into_iter()
        .filter(|&f| flag(&ability["data"], "stream", 4, f))
        .collect();
    values.insert("audio_formats".into(), json!(formats));
    Ok(values)
}

pub fn write(session: &Session, name: &str, value: &Value) -> Res<Map<String, Value>> {
    let &(name, prop, check) = SETTINGS
        .iter()
        .find(|s| s.0 == name)
        .ok_or_else(|| bad("That setting cannot be changed."))?;
    let now = if matches!(
        check,
        AlarmSchedule | AlarmArea | LightSchedule | Calibration | Patrol
    ) {
        read(session, &[name])?
            .remove(name)
            .ok_or_else(|| other("This camera does not support that setting."))?
    } else {
        Value::Null
    };
    set(session, &[(prop, build(check, value, &now)?)])?;
    read(session, &[name])
}

fn set(session: &Session, values: &[(u64, Value)]) -> Res<()> {
    let list: Vec<Value> = values
        .iter()
        .map(|(p, v)| json!({"dpid": p, "value": v}))
        .collect();
    let message = session.request(SET, json!({"dplist": list}))?;
    for item in message["data"]["dplist_result"]
        .as_array()
        .into_iter()
        .flatten()
    {
        match item["code"].as_i64().unwrap_or(OK) {
            OK => {}
            1114 => return Err(other("This camera does not support that setting.")),
            code => {
                return Err(other(format!(
                    "The camera did not accept that setting (code {code})."
                )))
            }
        }
    }
    Ok(())
}

pub fn act(session: &Session, name: &str, position: &Value) -> Res<Map<String, Value>> {
    if name == "sync_clock" {
        let now = chrono::Local::now();
        let minutes = now.offset().local_minus_utc() as i64 / 60;
        let zone = minutes.signum() * (minutes.abs() / 60 * 100 + minutes.abs() % 60);
        set(
            session,
            &[
                (0x30100, json!(zone)),
                (0x30102, json!(now.format("%Y-%m-%d %H:%M:%S").to_string())),
            ],
        )?;
        return read(session, &["timezone", "time"]);
    }
    if let Some(flag) = match name {
        "save" => Some(1),
        "go" => Some(2),
        "delete" => Some(3),
        _ => None,
    } {
        session.request(
            ACTION,
            json!({"daid": 0x60201, "vsbmp": 1, "in": {
            "ctrl_flag": flag, "pos_mark_id_cnt": 1, "pos_mark_id": [number(position, 0, 31)?]}}),
        )?;
        return if name == "go" {
            Ok(Map::new())
        } else {
            read(session, &["positions"])
        };
    }
    let params = match name {
        "reboot" => json!({"daid": 0x10202}),
        "format_sd" => json!({"daid": 0x20200}),
        "guard" => json!({"daid": 0x60202}),
        "calibrate" => json!({"daid": 0x60204, "vsbmp": 1}),
        "flip" => json!({"daid": 0x80200, "in": {"action": 1}}),
        _ => return Err(bad("Unknown camera action.")),
    };
    match session.request(ACTION, params) {
        // A restarting camera may hang up before it answers.
        Err(e) if e.kind == Kind::NoReply && name == "reboot" => {}
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    Ok(Map::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ok(name: &str, value: Value, now: Value) -> Option<Value> {
        build(
            SETTINGS.iter().find(|s| s.0 == name).unwrap().2,
            &value,
            &now,
        )
        .ok()
    }
    #[test]
    fn values_are_checked() {
        let n = Value::Null;
        for (name, value) in [
            ("volume", json!(0)),
            ("volume", json!(101)),
            ("volume", json!(true)),
            ("volume", json!("5")),
            ("alarm", json!(1)),
            ("light", json!(3)),
            ("firmware", json!("x")),
            ("calibration", json!({"on": true, "at": "8:00"})),
            ("calibration", json!({"on": true, "at": "24:00"})),
            ("alarm_schedule", json!({})),
        ] {
            assert!(
                ok(name, value.clone(), n.clone()).is_none(),
                "{name} {value}"
            );
        }
        assert_eq!(ok("volume", json!(45), n.clone()), Some(json!(45)));
        assert_eq!(
            ok("calibration", json!({"on": true, "at": "03:05"}), n),
            Some(json!({"enable": true, "timespot": "03:05:00"}))
        );
        let area =
            json!({"alarm_area_row_cnt": 2, "alarm_area_line_cnt": 2, "alarm_area": [1, 1, 1, 1]});
        assert!(ok("alarm_area", json!([1, 1, 1]), area.clone()).is_none());
        assert!(ok("alarm_area", json!([1, 1, 1, 2]), area.clone()).is_none());
        assert_eq!(
            ok("alarm_area", json!([0, 1, 1, 1]), area).unwrap()["alarm_area"],
            json!([0, 1, 1, 1])
        );
    }
    #[test]
    fn patrol_rules() {
        let now = json!({"ptz_position_total_cnt": 6, "ptz_cruise_route_position_max": 6, "ptz_timer_enable": false, "mode_priority": 1});
        let route = |stops: Value, start: &str| json!({"route": {"on": true, "stops": stops, "minutes": 5, "start": start, "end": "20:00"}});
        for v in [
            json!([]),
            json!({}),
            route(json!([0]), "08:00"),
            route(json!([0, 6]), "08:00"),
            route(json!([1, 1]), "08:00"),
            route(json!([0, 1]), "21:00"),
            json!({"guard": {"on": true, "times": [{"id": 0, "start": "08:00", "end": "12:00"}, {"id": 1, "start": "11:00", "end": "13:00"}]}}),
        ] {
            assert!(ok("patrol", v.clone(), now.clone()).is_none(), "{v}");
        }
        let out = ok("patrol", route(json!([2, 0]), "08:00"), now).unwrap();
        assert_eq!(
            out["ptz_auto_route_info"],
            json!([{"s_time": "08:00:00", "e_time": "20:00:00", "pos_cnt": 2,
            "auto_position": [{"id": 2, "stay_sec": 300}, {"id": 0, "stay_sec": 300}]}])
        );
        assert_eq!(out["mode_priority"], 1);
    }
}
