use super::*;

fn data() -> Value {
    json!({
        "mag": 5.1, "depth": 48, "place": "Sunda \"Strait\"\n\\", "event": "quake", "tsunami": null, "nothing": null,
        "felt": [{ "level": "III", "place": "Lemong" }, { "level": "II", "place": "Semaka" }], "calm": [],
        "alert": { "name": "Home" },
    })
}

fn text(template: &str) -> String {
    render(template, &data()).unwrap()
}

fn error(template: &str) -> Error {
    message(template, &data()).unwrap_err()
}

#[test]
fn values() {
    assert_eq!(
        text("M{{ mag }}, {{depth}} km, {{ alert.name | upper }}"),
        "M5.1, 48 km, HOME"
    );
    assert_eq!(
        text("{{ mag | round }}{{ nothing }}{{ tsunami.headline }}|{{ nothing | json }}"),
        "5|null"
    );
    assert_eq!(text("{{ felt | json }}"), data()["felt"].to_string());
    assert_eq!(
        text(r#"{"a":{"b":{}}}"#),
        r#"{"a":{"b":{}}}"#,
        "closing braces of JSON are only text"
    );
}

#[test]
fn text_cannot_leave_its_json_string() {
    let done = message(r#"{"p":"{{ place }}"}"#, &data()).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&done).unwrap()["p"],
        data()["place"]
    );
    let tricky = json!({ "place": r#"","evil":"{{ mag }}{% for x in y %}"# });
    let done: Value = serde_json::from_str(&message(r#"{"p":"{{ place }}"}"#, &tricky).unwrap()).unwrap();
    assert_eq!(
        done,
        json!({ "p": tricky["place"] }),
        "data is never read as a template"
    );
}

#[test]
fn loops() {
    let list = "{% for f in felt %}{{ loop.index }}:{{ f.level }} {{ f.place }}{% if not loop.last %}, {% endif %}{% endfor %}";
    assert_eq!(text(list), "1:III Lemong, 2:II Semaka");
    assert_eq!(
        text("{% for f in calm %}x{% endfor %}{% for f in nothing %}x{% endfor %}."),
        "."
    );
    let nested =
        "{% for a in felt %}{% for b in felt %}{{ loop.index }}{% endfor %}{{ loop.index }} {% endfor %}";
    assert_eq!(text(nested), "121 122 ");
    assert_eq!(
        error("{% for f in felt %}{% endfor %}{{ f }}").why,
        "There is no `f`."
    );
}

#[test]
fn conditions() {
    let is = |c: &str| text(&format!("{{% if {c} %}}y{{% else %}}n{{% endif %}}"));
    for yes in [
        "mag >= 5",
        "mag > 5 and mag < 6",
        "event == 'quake'",
        "not tsunami",
        "felt",
        "not calm",
        "depth == 48.0",
        "tsunami or mag > 5",
        "nothing != 3",
        "true",
        "alert.name != \"Work\"",
    ] {
        assert_eq!(is(yes), "y", "{yes}");
    }
    for no in [
        "mag >= 5.2",
        "tsunami",
        "nothing > 0",
        "nothing < 9",
        "mag > 5 and tsunami",
        "event == 5",
        "false",
        "not mag",
    ] {
        assert_eq!(is(no), "n", "{no}");
    }
    assert_eq!(
        text("{% if mag > 7 %}a{% elif mag > 5 %}b{% elif mag > 4 %}c{% else %}d{% endif %}"),
        "b"
    );
}

#[test]
fn mistakes_name_their_line() {
    let at = |t: &str| error(t).line.unwrap();
    assert_eq!(at("\n\n{{ magg }}"), 3);
    assert_eq!(at("\n{% for f in\nfelt %}\n{{ f.nope }}{% endfor %}"), 4);
    for bad in [
        "{{ mag",
        "{% if mag %}",
        "{% for f in felt %}{% endif %}",
        "{% endif %}",
        "{% for f felt %}{% endfor %}",
        "{% set a = 1 %}",
        "{{ }}",
        "{{ mag mag }}",
        "{{ mag | shell }}",
        "{{ felt }}",
        "{% if mag >= %}{% endif %}",
        "{{ a() }}",
        "{% if mag %}{% else %}{% else %}{% endif %}",
        "{% for a.b in felt %}{% endfor %}",
        "{{ 'x }}",
        "{{ 1.2.3 }}",
        "{% %}",
        "{% for m in mag %}{% endfor %}",
        "{% if (mag) %}{% endif %}",
        "{{ mag + 1 }}",
        "{% include x %}",
    ] {
        assert_eq!(at(bad), 1, "{bad}");
    }
    assert_eq!(error("{ \"a\": }").line, None);
}

#[test]
fn nothing_gets_out_of_hand() {
    let many = json!({ "l": vec![0; 100], "s": "x".repeat(1000) });
    let loops = |n: usize, inside: &str| {
        format!(
            "{}{inside}{}",
            "{% for a in l %}".repeat(n),
            "{% endfor %}".repeat(n)
        )
    };
    assert_eq!(
        render(&loops(4, ""), &many).unwrap_err().why,
        "This takes too many steps."
    );
    assert!(
        render(&loops(1, "{{ s }}"), &many)
            .unwrap_err()
            .why
            .contains("longer than")
    );
    assert!(
        render(&loops(9, ""), &many)
            .unwrap_err()
            .why
            .contains("inside each other")
    );
    assert!(render(&"x".repeat(MAX_TEMPLATE + 1), &many).is_err());
    assert!(render(&"{% if 1 %}".repeat(700), &many).is_err());
}

#[test]
fn length_is_counted_in_characters() {
    // a "é" takes two bytes and a "中" three
    for letter in ["é", "中"] {
        let longest = letter.repeat(MAX_TEMPLATE);
        assert!(render(&longest, &data()).is_ok(), "{letter}");
        assert_eq!(
            render(&(longest + letter), &data()).unwrap_err().why,
            "The message is longer than 8000 characters."
        );
    }
    let written = |times: usize| {
        let data = json!({ "l": vec![0; times], "s": "中".repeat(1000) });
        render("{% for a in l %}{{ s }}{% endfor %}", &data).map(|text| text.chars().count())
    };
    assert_eq!(written(16), Ok(MAX_OUTPUT));
    assert_eq!(
        written(17).unwrap_err().why,
        "The finished message is longer than 16000 characters."
    );
}

#[test]
fn any_text_is_an_answer_or_an_error_but_never_a_panic() {
    let parts = [
        "{{", "}}", "{%", "%}", " for ", "if ", "f", " in ", "felt", "endfor", "|", "json", "é", "\"", "'",
        "-", ".", "\n", "==",
    ];
    let mut seed = 7_u64;
    for _ in 0..20_000 {
        let mut template = String::new();
        for _ in 0..12 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            template += parts[(seed >> 33) as usize % parts.len()];
        }
        let _ = message(&template, &data());
    }
}
