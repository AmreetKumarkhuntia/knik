use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn a_click_needs_a_target_and_unused_sessions_are_not_closed() {
    let session = BrowserSession::new();
    let error = session.click(Some(""), None, 100).await.unwrap_err();
    assert_eq!(error.to_string(), "Provide either 'selector' or 'text' to identify what to click.");
    session.close().await;
    assert_eq!(cleanup_idle(Some(0)).await, 0);
}

#[tokio::test]
async fn a_lock_without_a_living_owner_is_removed() {
    let profile = std::env::temp_dir().join(format!("knik-lock-{}", std::process::id()));
    std::fs::create_dir_all(&profile).unwrap();
    let lock = profile.join("SingletonLock");
    clear_stale_singleton_lock(&profile).await;
    std::fs::write(&lock, "").unwrap();
    clear_stale_singleton_lock(&profile).await;
    assert!(!lock.exists());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(format!("some-host-{}", std::process::id()), &lock).unwrap();
        clear_stale_singleton_lock(&profile).await;
        assert!(lock.symlink_metadata().is_ok());
    }
    std::fs::remove_dir_all(profile).unwrap();
}

const START: &str = r##"<!doctype html><title>Start</title>
<img src="/hang">
<p>Hello <b>World</b></p> <script>const hidden = "not shown"</script>
<nav><a href="/next">Go  on</a> <a href="/broken">Broken</a></nav>
<a href="/file" download>File</a> <a href="#place">Place</a>
<a href="/next">EMOJI</a>
<button id="ask" onclick="alert('hi'); document.title = 'Asked'">Ask me</button>
<button id="covered">Covered</button>
<div id="cover" style="position:absolute"></div>
<button id="off" disabled>Off</button>
<div id="shadow"></div>
<div style="height:3000px"></div>
<form action="/search"><input name="q" value="old"><input type="date" name="d" value="2020-01-01"></form>
<div id="note" contenteditable>old note</div>
<script>
    setTimeout(() => document.body.insertAdjacentHTML("beforeend",
        `<button id="late" onclick="document.title = 'Late'">Late one</button>`), 300);
    const box = document.getElementById("covered").getBoundingClientRect();
    document.getElementById("cover").style.cssText +=
        `;left:${box.x}px;top:${box.y}px;width:${box.width}px;height:${box.height}px`;
    document.getElementById("shadow").attachShadow({ mode: "open" }).innerHTML =
        `<button id="inner" onclick="document.title = 'Shadow'">In the shadow</button>`;
</script>"##;

async fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = vec![0; 8192];
                let length = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).to_string();
                let path = request.split(' ').nth(1).unwrap_or_default();
                let page = |title: &str| {
                    format!("<title>{title}</title><p>{title}</p><a href='#' onclick='history.back()'>Back</a>")
                };
                let agent = request.lines().find(|line| line.starts_with("User-Agent")).unwrap_or_default();
                let (head, body) = match path {
                    "/" => ("200 OK", START.replace("EMOJI", &format!("{}\u{1F600}", "x".repeat(119)))),
                    "/next" => ("200 OK", page("Next")),
                    "/agent" => ("200 OK", page(agent)),
                    "/redirect" => ("302 Found\r\nlocation: /next", String::new()),
                    "/script-redirect" => ("200 OK", "<title>Old</title><script>location = '/next'</script>".into()),
                    "/file" => ("200 OK\r\ncontent-disposition: attachment", "data".into()),
                    "/broken" => return,
                    "/hang" => {
                        tokio::time::sleep(Duration::from_secs(600)).await;
                        return;
                    }
                    search if search.starts_with("/search") => ("200 OK", page(search)),
                    _ => ("404 Not Found", page("Missing")),
                };
                let head = format!(
                    "HTTP/1.1 {head}\r\ncontent-type: text/html; charset=utf-8\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all((head + &body).as_bytes()).await;
            });
        }
    });
    address
}

#[tokio::test]
#[ignore = "starts the installed browser"]
async fn drives_a_real_browser() {
    let profile = std::env::temp_dir().join(format!("knik-browser-test-{}", std::process::id()));
    let profile_dir = Some(profile.display().to_string());
    Config::install(Config { browser_profile_dir: profile_dir, browser_headless: true, ..Config::from_env() });
    assert_eq!(Config::current().browser_profile_path(), profile);
    let site = serve().await;
    let session = BrowserSession::new();
    let result = tokio::spawn(browse(session.clone(), site)).await;
    session.close().await;
    std::fs::remove_dir_all(&profile).unwrap();
    result.unwrap();
}

async fn browse(session: Arc<BrowserSession>, site: String) {
    let started = Instant::now();
    let open = async |path: &str| session.navigate(&format!("{site}{path}")).await;

    // The page is read although one of its images never arrives.
    assert_eq!(open("/").await.unwrap(), ("Start".into(), Some(200)));
    assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
    let text = session.text(None).await.unwrap().unwrap();
    assert!(text.contains("Hello World") && !text.contains("not shown"), "{text}");
    assert_eq!(session.text(Some("p")).await.unwrap().as_deref(), Some("Hello World"));
    assert_eq!(session.text(Some("#inner")).await.unwrap().as_deref(), Some("In the shadow"));
    assert_eq!(session.text(Some(".none")).await.unwrap(), None);
    let invalid = session.text(Some("p[")).await.unwrap_err().to_string();
    assert!(invalid.contains("is not a valid selector"), "{invalid}");

    let links = session.links(Some("nav"), 50).await.unwrap();
    assert_eq!(links[0], Link { text: "Go on".into(), href: format!("{site}/next") });
    assert_eq!(links.len(), 2);
    let links = session.links(None, 5).await.unwrap();
    assert_eq!((links.len(), links[4].text.as_str()), (5, format!("{}\u{FFFD}", "x".repeat(119)).as_str()));

    // A dialog is dismissed, a late element is waited for, and what is in the way is named.
    assert_eq!(session.click(Some("#ask"), None, 5000).await.unwrap(), "Asked");
    assert_eq!(session.click(None, Some("late ONE"), 5000).await.unwrap(), "Late");
    assert_eq!(session.click(None, Some("in the shadow"), 5000).await.unwrap(), "Shadow");
    for (selector, reason) in [
        ("#covered", "<div> covers it"),
        ("#off", "it is disabled"),
        ("script", "it is not visible"),
        (".none", "it is not on the page"),
    ] {
        let error = session.click(Some(selector), None, 300).await.unwrap_err().to_string();
        assert_eq!(error, format!("Timeout 300ms exceeded waiting for selector '{selector}': {reason}"));
    }
    let error = session.click(None, Some("not shown"), 300).await.unwrap_err().to_string();
    assert_eq!(error, "Timeout 300ms exceeded waiting for text \"not shown\": it is not on the page");
    assert_eq!(session.click(None, Some("File"), 5000).await.unwrap(), "Shadow");
    assert_eq!(session.click(None, Some("Place"), 5000).await.unwrap(), "Shadow");
    assert_eq!(open("/#place").await.unwrap().1, None);

    // Typing replaces what was there, or adds to it, and Enter submits.
    let field = "input[name=q]";
    assert_eq!(session.type_text("#note", "new \u{e9}\u{1F600}\nline", true, false).await.unwrap(), None);
    let note = session.text(Some("#note")).await.unwrap().unwrap();
    assert!(note.starts_with("new \u{e9}\u{1F600}\n") && note.ends_with("line"), "{note:?}");
    session.type_text("input[name=d]", "", true, false).await.unwrap();
    session.type_text(field, "A-b", true, false).await.unwrap();
    let title = session.type_text(field, "@ 1", false, true).await.unwrap();
    assert_eq!(title.as_deref(), Some("/search?q=A-b%40+1&d="));

    // Going back shows the page as it was left. Then a link, and pages that do not load.
    assert_eq!(session.click(None, Some("Back"), 5000).await.unwrap(), "Shadow");
    assert_eq!(session.click(None, Some("go on"), 5000).await.unwrap(), "Next");
    assert_eq!(open("/missing").await.unwrap(), ("Missing".into(), Some(404)));
    assert_eq!(open("/redirect").await.unwrap(), ("Next".into(), Some(200)));
    assert_eq!(open("/script-redirect").await.unwrap().0, "Next");
    let agent = open("/agent").await.unwrap().0;
    assert_eq!(agent, format!("User-Agent: {USER_AGENT}"));
    let error = open("/broken").await.unwrap_err().to_string();
    assert_eq!(error, format!("net::ERR_EMPTY_RESPONSE at {site}/broken"));
    assert!(session.navigate("no url").await.unwrap_err().to_string().contains("invalid URL"));
    assert_eq!(session.navigate("about:blank").await.unwrap(), (String::new(), None));

    // A closed tab and a browser that died are opened again.
    let page = session.page().await.unwrap();
    page.cdp.call("Page.close", json!({})).await.ok();
    assert!(page.cdp.wait(|_| false).await.is_err());
    drop(page);
    assert_eq!(open("/next").await.unwrap().0, "Next");
    session.open.lock().await.as_mut().unwrap().browser.kill().await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(open("/next").await.unwrap().0, "Next");

    // Only an idle browser is closed, and it starts again when needed.
    assert_eq!(cleanup_idle(Some(60)).await, 0);
    let in_use = session.page().await.unwrap();
    assert_eq!(cleanup_idle(Some(0)).await, 0);
    drop(in_use);
    assert_eq!(cleanup_idle(Some(0)).await, 1);
    assert_eq!(open("/next").await.unwrap().0, "Next");
}
