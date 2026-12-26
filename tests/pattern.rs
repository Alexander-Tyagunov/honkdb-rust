//! Patterns, with an imitation of the server. `conformance.rs` tries them with a real one.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::{Reply, Server};
use lobsterdb::{Error, Kind, Pattern, PatternResult};

const PART: &str = r#"{"start":0,"end":3,"level":0,"text":"private words"}"#;
const COLUMN: &str = r#"{"fits":1,"breaks":2,"empty":3,"examples":[{"id":"7","value":"private","cut":true,"fits":false,"stops_at":900}],"condition":"private matches"}"#;

fn answer(parts: &str, values: &str, column: Option<&str>) -> String {
    let column = column.map_or(String::new(), |column| format!(r#","column":{column}"#));
    format!(r#"{{"parts":[{parts}],"values":[{values}]{column}}}"#)
}

fn ask(pattern: &Pattern, answer: String) -> Result<PatternResult, Error> {
    Server::with_json(answer).client().try_pattern(pattern)
}

fn assert_hides(error: &Error) {
    let shown = format!("{error} {error:?} {error:#?}");
    assert!(!shown.contains("private"), "{shown}");
}

#[test]
fn a_request_has_only_what_the_program_sets() {
    let server = Server::start(|request| Reply::error(request, 400, "a_test"));
    let db = server.client();
    for pattern in [
        Pattern::new("a\"\\d"),
        Pattern::new("a").values(Vec::<String>::new()),
        Pattern::new("a").values(["b", ""]).field("things", "name"),
    ] {
        let error = db.try_pattern(&pattern).unwrap_err();
        assert_eq!((error.op(), error.code()), (Some("try_pattern"), Some("a_test")));
    }
    let requests = server.requests();
    let bodies: Vec<&str> = requests.iter().map(|request| request.text()).collect();
    let expected = [
        r#"{"pattern":"a\"\\d"}"#,
        r#"{"pattern":"a","values":[]}"#,
        r#"{"pattern":"a","values":["b",""],"column":{"collection":"things","field":"name"}}"#,
    ];
    assert_eq!(bodies, expected);
    assert!(requests.iter().all(|request| request.path == "/v1/pattern"));
}

#[test]
fn an_empty_name_is_not_sent() {
    let server = Server::with_json(answer("", "", None));
    for (collection, field) in
        [("", "private"), ("private", ""), (" ", "private"), ("private", "\t")]
    {
        let error = server
            .client()
            .try_pattern(&Pattern::new("private").field(collection, field))
            .unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::Request, None));
        assert_hides(&error);
    }
    assert_eq!(server.connections(), 0);
}

#[test]
fn the_result_has_each_part_and_no_summary_shows_data() {
    let pattern = Pattern::new("private").values(["private", "é"]).field("private", "private");
    let fits = r#"{"fits":true},{"fits":false,"stops_at":2}"#;
    let result = ask(&pattern, answer(PART, fits, Some(COLUMN))).unwrap();
    let part = &result.parts[0];
    assert_eq!((part.start, part.end, part.level, &*part.text), (0, 3, 0, "private words"));
    let seen: Vec<_> = result.values.iter().map(|one| (one.fits, one.stops_at)).collect();
    assert_eq!(seen, [(true, None), (false, Some(2))]);
    let column = result.column.as_ref().unwrap();
    assert_eq!((column.fits, column.breaks, column.empty), (1, 2, 3));
    assert_eq!(column.condition, "private matches");
    // The value is cut, so the place can be after its end.
    let one = &column.examples[0];
    assert_eq!(
        (one.id, &*one.value, one.cut, one.fits, one.stops_at),
        (7, "private", true, false, Some(900))
    );
    let shown = format!("{pattern:?} {result:?} {part:?} {column:?} {one:?} {result:#?}");
    assert!(!shown.contains("private"), "{shown}");
}

/// A program can use the places to cut its texts, which must not end the program.
#[test]
fn a_place_that_is_not_in_the_text_is_a_wrong_answer() {
    let part = |start: &str, end: &str| {
        let part = format!(r#"{{"start":{start},"end":{end},"level":0,"text":"private"}}"#);
        ask(&Pattern::new("aé"), answer(&part, "", None))
    };
    for (start, end) in [("0", "1"), ("1", "3"), ("0", "3"), ("3", "3")] {
        assert!(part(start, end).is_ok(), "{start} {end}");
    }
    for (start, end) in [("0", "2"), ("2", "3"), ("0", "4"), ("3", "1"), ("-1", "1"), ("0", "null")]
    {
        let error = part(start, end).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{start} {end}");
        assert_hides(&error);
    }
    let text = |at: &str| {
        let fit = format!(r#"{{"fits":false,"stops_at":{at}}}"#);
        ask(&Pattern::new("a").values(["aé"]), answer("", &fit, None))
    };
    assert!(text("1").is_ok() && text("null").is_ok());
    for at in ["2", "4", "-1", "9223372036854775807", "\"1\"", "1.0"] {
        assert_eq!(text(at).unwrap_err().kind(), Kind::Protocol, "{at}");
    }
}

#[test]
fn an_answer_that_lacks_a_result_is_wrong() {
    let one = r#"{"fits":true}"#;
    let two = format!("{one},{one}");
    let texts = Pattern::new("private").values(["private"]);
    let field = Pattern::new("private").field("private", "private");
    assert!(ask(&texts, answer("", one, None)).is_ok());
    assert!(ask(&field, answer("", "", Some(COLUMN))).is_ok());
    let without_examples = COLUMN.replacen("\"examples\"", "\"later\"", 1);
    for (pattern, wrong) in [
        (&texts, answer("", "", None)),
        (&texts, answer("", &two, None)),
        (&texts, answer("", one, Some(COLUMN))),
        (&texts, answer("", "{}", None)),
        (&texts, r#"{"parts":[]}"#.to_owned()),
        (&texts, format!(r#"{{"values":[{one}]}}"#)),
        (&field, answer("", "", None)),
        (&field, answer("", "", Some("null"))),
        (&field, answer("", one, Some(COLUMN))),
        (&field, answer("", "", Some(&without_examples))),
        (&field, answer("", "", Some(&COLUMN.replacen("\"7\"", "\"0\"", 1)))),
        (&field, answer("", "", Some(&COLUMN.replacen("\"breaks\":2", "\"breaks\":-2", 1)))),
    ] {
        let error = ask(pattern, wrong.clone()).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{wrong}");
        assert_hides(&error);
    }
}
