//! A minimal browser for the web admin tests: keeps cookies, doesn't follow
//! redirects, and reads hidden form fields out of pages.

use std::collections::HashMap;

use halo_server::testing::{TestServer, TestUser};
use reqwest::header::{HeaderMap, COOKIE, LOCATION, SET_COOKIE};
use reqwest::{redirect, Client, StatusCode};

pub struct Page {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Page {
    /// The `Location` of a redirect.
    pub fn location(&self) -> &str {
        self.headers
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    /// The `value` of the form field `name` (`name="…" value="…"`).
    pub fn field(&self, name: &str) -> String {
        field(&self.body, name).unwrap_or_else(|| panic!("no field {name} in:\n{}", self.body))
    }

    /// Only the cells of the table row with this exact ID.
    pub fn row(&self, id: &str) -> &str {
        self.body
            .split_once(&format!(r#"<tr id="{id}">"#))
            .and_then(|(_, cells)| cells.split_once("</tr>"))
            .map(|(cells, _)| cells)
            .unwrap_or_else(|| panic!("missing table row {id}"))
    }

    /// The raw `Set-Cookie` headers.
    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect()
    }

    pub fn assert_status(&self, status: u16) -> &Self {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        self
    }

    pub fn assert_contains(&self, text: &str) -> &Self {
        assert!(
            self.body.contains(text),
            "missing {text:?} in:\n{}",
            self.body
        );
        self
    }

    pub fn assert_not_contains(&self, text: &str) -> &Self {
        assert!(
            !self.body.contains(text),
            "unexpected {text:?} in:\n{}",
            self.body
        );
        self
    }
}

/// The `value` of the first input named `name` in `html`.
pub fn field(html: &str, name: &str) -> Option<String> {
    let at = html.find(&format!("name=\"{name}\""))?;
    let tag_end = at + html[at..].find('>')?;
    let tag = &html[at..tag_end];
    let start = tag.find("value=\"")? + "value=\"".len();
    let end = tag[start..].find('"')?;
    Some(tag[start..start + end].to_string())
}

pub struct Browser {
    client: Client,
    base: String,
    pub cookies: HashMap<String, String>,
}

impl Browser {
    pub fn new(server: &TestServer) -> Browser {
        Browser {
            client: Client::builder()
                .redirect(redirect::Policy::none())
                .build()
                .unwrap(),
            base: server.url(),
            cookies: HashMap::new(),
        }
    }

    fn cookie_header(&self) -> String {
        self.cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    async fn finish(&mut self, resp: reqwest::Response) -> Page {
        let status = resp.status();
        let headers = resp.headers().clone();
        for value in headers.get_all(SET_COOKIE) {
            let text = value.to_str().unwrap();
            let pair = text.split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            if value.is_empty() || text.contains("Max-Age=0") {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_string(), value.to_string());
            }
        }
        let body = resp.text().await.unwrap();
        Page {
            status,
            headers,
            body,
        }
    }

    pub async fn get(&mut self, path: &str) -> Page {
        let resp = self
            .client
            .get(format!("{}{path}", self.base))
            .header(COOKIE, self.cookie_header())
            .send()
            .await
            .unwrap();
        self.finish(resp).await
    }

    /// POSTs a form (`application/x-www-form-urlencoded`).
    pub async fn post(&mut self, path: &str, fields: &[(&str, &str)]) -> Page {
        let body = serde_urlencoded::to_string(fields).unwrap();
        let resp = self
            .client
            .post(format!("{}{path}", self.base))
            .header(COOKIE, self.cookie_header())
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .unwrap();
        self.finish(resp).await
    }

    /// [`Browser::post`] with owned values.
    pub async fn post_owned(&mut self, path: &str, fields: &[(&str, String)]) -> Page {
        let refs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        self.post(path, &refs).await
    }

    /// Post/redirect/get: POSTs the form, expects a 303 and returns the page
    /// it redirects to.
    pub async fn submit(&mut self, path: &str, fields: &[(&str, &str)]) -> Page {
        let page = self.post(path, fields).await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
        let to = page.location().to_string();
        assert!(to.starts_with('/'), "redirect to {to}");
        self.get(&to).await
    }

    /// Signs in through the sign-in page; panics unless it works.
    pub async fn sign_in(&mut self, server: &TestServer, user: &TestUser) -> Page {
        let page = self.get("/admin/signin").await;
        let csrf = page.field("csrf");
        let code = server.totp(user);
        let page = self
            .post(
                "/admin/signin",
                &[
                    ("csrf", &csrf),
                    ("username", &user.username),
                    ("password", &user.password),
                    ("code", &code),
                ],
            )
            .await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
        assert_eq!(page.location(), "/admin");
        page
    }

    /// The session's CSRF token, read from a signed-in page.
    pub async fn csrf(&mut self, path: &str) -> String {
        self.get(path).await.field("csrf")
    }
}
