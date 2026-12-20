use super::corpus::read_json;
use serde_json::{Value, json};

fn kickoff() -> Value {
    let questions = read_json("questions.json");
    let case = questions["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["id"] == "q019-duplicate-capture")
        .unwrap();
    let state = read_json("source-state.json");
    let captures = &state["logical_meetings"]["aurora-kickoff-a"]["captures"];
    let primary = format!("meeting:{}", captures[0].as_str().unwrap());
    let other = captures[1].as_str().unwrap();
    assert_eq!(case["expected"][0]["id"], primary);
    assert_eq!(case["must_not"][0], format!("meeting:{other}"));
    let mut hit = case["expected"][0].clone();
    hit["captures"] = json!({
        "primary_capture_ref": primary,
        "also_recorded_by": [{
            "recorder_ref":"device:secondary",
            "capture_ref":format!("meeting:{other}"),
            "uri":format!("meeting://{other}")
        }]
    });
    json!({
        "answer_version":1, "items":[hit], "cut":false,
        "coverage":{"expected":1,"returned":1,"missing":[]}, "omissions":[]
    })
}

#[test]
fn answer_schema_paging_and_age_are_optional_and_bounded() {
    for operation in ["search", "card"] {
        let schema = read_json(&format!("schema/{operation}.answer.schema.json"));
        let validator = jsonschema::validator_for(&schema).unwrap();
        let mut page = kickoff();
        page["items"][0].as_object_mut().unwrap().remove("captures");
        assert!(
            validator.is_valid(&page),
            "{operation} rejected a v1 answer"
        );
        page["cut"] = json!(true);
        page["next_cursor"] = json!("a_2-".repeat(128));
        for age in [json!(null), json!(0), json!(42)] {
            page["coverage"]["index_age_ms"] = age;
            assert!(validator.is_valid(&page), "{operation}: {page}");
        }
        for invalid in [json!(-1), json!(1.5), json!("12"), json!(false)] {
            let mut bad = page.clone();
            bad["coverage"]["index_age_ms"] = invalid;
            assert!(!validator.is_valid(&bad), "{operation}: {bad}");
        }
        for invalid in [
            json!(""),
            json!("a".repeat(513)),
            json!("raw query"),
            json!(7),
            json!(null),
        ] {
            page["next_cursor"] = invalid;
            assert!(!validator.is_valid(&page), "{operation}: {page}");
        }
    }
}

#[test]
fn answer_schema_grouped_capture_keeps_the_actual_citation() {
    for operation in ["search", "card"] {
        let schema = read_json(&format!("schema/{operation}.answer.schema.json"));
        let validator = jsonschema::validator_for(&schema).unwrap();
        let mut answer = kickoff();
        assert!(validator.is_valid(&answer), "{operation}: {answer}");
        let hit = &mut answer["items"][0];
        let secondary = hit["captures"]["also_recorded_by"][0].clone();
        hit["cite"] = secondary["capture_ref"].clone();
        hit["speaker"] = json!("Speaker 2");
        hit["time"] = json!("00:01:25");
        assert_ne!(hit["cite"], hit["captures"]["primary_capture_ref"]);
        assert!(validator.is_valid(&answer), "{operation}: {answer}");

        for field in ["primary_capture_ref", "also_recorded_by"] {
            let mut bad = answer.clone();
            bad["items"][0]["captures"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(
                !validator.is_valid(&bad),
                "{operation} accepted missing {field}"
            );
        }
        for field in ["recorder_ref", "capture_ref", "uri"] {
            let mut bad = answer.clone();
            let entry = &mut bad["items"][0]["captures"]["also_recorded_by"][0];
            entry.as_object_mut().unwrap().remove(field);
            assert!(
                !validator.is_valid(&bad),
                "{operation} accepted missing {field}"
            );
        }
        for (pointer, invalid) in [
            ("/primary_capture_ref", json!("meeting:")),
            ("/also_recorded_by", json!({})),
            ("/also_recorded_by", json!([secondary, secondary])),
            ("/also_recorded_by/0/recorder_ref", json!(" ")),
            ("/also_recorded_by/0/capture_ref", json!("task:wrong")),
            ("/also_recorded_by/0/uri", json!("https://example.invalid")),
            ("/also_recorded_by/0/uri", json!("meeting://")),
        ] {
            let mut bad = answer.clone();
            *bad["items"][0]["captures"].pointer_mut(pointer).unwrap() = invalid;
            assert!(!validator.is_valid(&bad), "{operation}: {bad}");
        }
        let others = &mut answer["items"][0]["captures"]["also_recorded_by"];
        *others = Value::Array(
            (0..17)
                .map(|i| {
                    json!({
                        "recorder_ref":format!("device:{i}"), "capture_ref":format!("meeting:{i}"),
                        "uri":format!("meeting://{i}")
                    })
                })
                .collect(),
        );
        assert!(
            !validator.is_valid(&answer),
            "{operation} accepted 17 other captures"
        );
        answer["items"][0]["captures"]["also_recorded_by"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(
            validator.is_valid(&answer),
            "{operation} rejected 16 other captures"
        );
    }
}
