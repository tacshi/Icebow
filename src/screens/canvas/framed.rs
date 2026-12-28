//! A canvas in a browser. The page's rules let in no script but the site's own, and a frame it fills
//! takes on those rules, so the canvas goes into a further one, which the host serves with rules of
//! its own (`/canvas/frame.html`) and `/canvas/frame.js` fills.

use serde_json::json;

use super::js_json;

/// Gives the canvas what a web view has elsewhere: a way to tell the app something, and to run what
/// the app sends.
const CARRIES: &str = r#"(() => {
  const app = window.parent;
  window.nsh = { postMessage: (said) => app.postMessage({ says: String(said) }, "*") };
  addEventListener("message", (event) => {
    if (event.source !== app || typeof event.data?.run !== "string") return;
    event.stopImmediatePropagation();
    const script = document.createElement("script");
    script.textContent = event.data.run;
    document.documentElement.append(script);
    script.remove();
  });
  addEventListener("DOMContentLoaded", () => app.postMessage({ open: true }, "*"));
})();"#;

/// `script` as the text of a script in a page, which no `</script` of its own ends early, in
/// whichever letters: to a script, `<\/` says the same.
fn in_page(script: &str) -> String {
    // Small letters of this kind take the room of their capitals, so what is found here is there too.
    let small = script.to_ascii_lowercase();
    let (mut safe, mut from) = (String::with_capacity(script.len()), 0);
    for (at, _) in small.match_indices("</script") {
        safe.push_str(&script[from..at]);
        safe.push_str("<\\/");
        from = at + 2;
    }
    safe + &script[from..]
}

/// What goes into the head of a canvas's page ahead of anything of its own: [`CARRIES`], and the
/// `shim` that a web view runs before a page elsewhere.
pub(super) fn carried(shim: &str) -> String {
    format!("<script>{CARRIES}</script><script>{}</script>", in_page(shim))
}

/// The page that shows the canvas `html`, called `title`.
pub(super) fn framed(title: &str, html: &str) -> String {
    let canvas = js_json(&json!({ "canvas": html, "title": title }));
    format!(
        "<!doctype html><meta charset=\"utf-8\"><style>html,body{{margin:0;height:100%}}\
         iframe{{display:block;border:0;width:100%;height:100%}}</style>\
         <script type=\"application/json\" id=\"canvas\">{canvas}</script>\
         <body><script src=\"/canvas/frame.js\"></script>"
    )
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn a_canvas_stays_whole_and_cannot_leave_what_holds_it() {
        let html = "<head></head><p>a</p><script>say('</p>')</script>";
        let page = framed("The </script> tag", html);
        let held = page.split_once("id=\"canvas\">").unwrap().1.split_once("</script>").unwrap().0;
        assert!(!held.contains('<'));
        let held: Value = serde_json::from_str(held).unwrap();
        assert_eq!(held["title"], "The </script> tag");
        assert_eq!(held["canvas"], html);
    }

    #[test]
    fn a_shim_cannot_end_its_own_script_in_whichever_letters() {
        let shim = "const ends = ['</script>', '</SCRIPT >', '</ScRiPt', '</p>', 'é</script'];";
        let carried = carried(shim);
        let shim_there = carried.rsplit_once("<script>").unwrap().1.strip_suffix("</script>").unwrap();
        assert_eq!(shim_there, "const ends = ['<\\/script>', '<\\/SCRIPT >', '<\\/ScRiPt', '</p>', 'é<\\/script'];");
        assert_eq!(carried.to_ascii_lowercase().matches("</script").count(), 2);
    }

    #[test]
    fn what_a_canvas_is_given_runs_in_its_head_before_anything_of_its_own() {
        let page = crate::screens::canvas::prepare_html_with_context_and_csp(
            "<html lang=\"en\"><head><script>own()</script></head><body>a</body></html>",
            &carried("shim()"),
            &json!({}),
            &json!({}),
            None,
        );
        assert!(page.starts_with("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">"), "{page}");
        assert_eq!(page.to_ascii_lowercase().matches("<!doctype").count(), 1);
        let at = |what: &str| page.find(what).unwrap_or_else(|| panic!("{what} in {page}"));
        assert!(at("Content-Security-Policy") < at("window.nsh ="));
        assert!(at("window.nsh =") < at("shim()"));
        assert!(at("shim()") < at("window.__icebowInit&&"));
        assert!(at("window.__icebowInit&&") < at("own()"));
    }
}
