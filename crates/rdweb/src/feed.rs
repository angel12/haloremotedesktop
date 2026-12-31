//! The RemoteApp and Desktop Connections feed (`webfeed.aspx`): an XML
//! `ResourceCollection` in the `http://schemas.microsoft.com/ts/2007/05/tswf`
//! namespace, listing each publisher's programs and desktops with links to
//! their `.rdp` files and icons. Elements are matched by local name.

use roxmltree::{Document, Node};

use crate::FeedError;

/// What a resource opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceKind {
    RemoteApp,
    Desktop,
    Other(String),
}

/// One program or desktop in the feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedResource {
    /// Stable across feed refreshes, e.g. `cpub-Notepad-Apps-CmsRdsh`.
    pub id: String,
    pub alias: String,
    /// The name people see.
    pub title: String,
    pub kind: ResourceKind,
    /// The `.rdp` file's path (or URL) on the RD Web server.
    pub rdp_url: Option<String>,
    /// The best icon: the largest PNG, else the raw `.ico`.
    pub icon_url: Option<String>,
    /// Folders it's filed under (`/` is the top).
    pub folders: Vec<String>,
    /// File types it opens, such as `.txt`.
    pub file_extensions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    /// The first publisher's name (the collection, usually).
    pub publisher: String,
    pub resources: Vec<FeedResource>,
}

fn children<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    node.children()
        .filter(move |n| n.is_element() && n.tag_name().name() == name)
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> Option<Node<'a, 'i>> {
    children(node, name).next()
}

fn attr(node: Node<'_, '_>, name: &str) -> String {
    node.attribute(name).unwrap_or_default().to_owned()
}

/// The pixel width of `Dimensions="32x32"`, 0 when missing.
fn width(icon: Node<'_, '_>) -> u32 {
    icon.attribute("Dimensions")
        .and_then(|d| d.split(['x', 'X']).next())
        .and_then(|w| w.trim().parse().ok())
        .unwrap_or(0)
}

fn icon(resource: Node<'_, '_>) -> Option<String> {
    let icons = child(resource, "Icons")?;
    let png = icons
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() != "IconRaw")
        .filter(|n| {
            n.attribute("FileType")
                .is_some_and(|t| t.eq_ignore_ascii_case("png"))
        })
        .filter(|n| n.attribute("FileURL").is_some())
        .max_by_key(|n| width(*n));
    png.or_else(|| child(icons, "IconRaw"))
        .and_then(|n| n.attribute("FileURL"))
        .map(str::to_owned)
}

fn resource(node: Node<'_, '_>) -> FeedResource {
    let rdp_url = child(node, "HostingTerminalServers")
        .into_iter()
        .flat_map(|h| children(h, "HostingTerminalServer"))
        .flat_map(|h| children(h, "ResourceFile"))
        .find(|f| {
            f.attribute("FileExtension")
                .is_none_or(|e| e.eq_ignore_ascii_case(".rdp"))
        })
        .and_then(|f| f.attribute("URL"))
        .map(str::to_owned);
    let kind = match node.attribute("Type").unwrap_or_default() {
        t if t.eq_ignore_ascii_case("RemoteApp") => ResourceKind::RemoteApp,
        t if t.eq_ignore_ascii_case("Desktop") => ResourceKind::Desktop,
        t => ResourceKind::Other(t.to_owned()),
    };
    FeedResource {
        id: attr(node, "ID"),
        alias: attr(node, "Alias"),
        title: attr(node, "Title"),
        kind,
        rdp_url,
        icon_url: icon(node),
        folders: child(node, "Folders")
            .into_iter()
            .flat_map(|f| children(f, "Folder"))
            .filter_map(|f| f.attribute("Name").map(str::to_owned))
            .collect(),
        file_extensions: child(node, "FileExtensions")
            .into_iter()
            .flat_map(|f| children(f, "FileExtension"))
            .filter_map(|f| f.attribute("Name").map(str::to_owned))
            .collect(),
    }
}

/// Parses a feed. Resources without an ID are skipped.
pub fn parse(xml: &str) -> Result<Feed, FeedError> {
    let doc = Document::parse(xml).map_err(|e| FeedError::NotAFeed(e.to_string()))?;
    let root = doc.root_element();
    if root.tag_name().name() != "ResourceCollection" {
        return Err(FeedError::NotAFeed(format!(
            "expected a ResourceCollection, got <{}>",
            root.tag_name().name()
        )));
    }
    let publishers: Vec<Node<'_, '_>> = children(root, "Publisher").collect();
    let publisher = publishers
        .first()
        .map(|p| attr(*p, "Name"))
        .unwrap_or_default();
    const MAX_RESOURCES: usize = 1024;
    let resources: Vec<_> = publishers
        .iter()
        .flat_map(|p| children(*p, "Resources"))
        .flat_map(|r| children(r, "Resource"))
        .take(MAX_RESOURCES + 1)
        .map(resource)
        .collect();
    if resources.len() > MAX_RESOURCES {
        return Err(FeedError::Protocol("too many workspace resources".into()));
    }
    let resources = resources.into_iter().filter(|r| !r.id.is_empty()).collect();
    Ok(Feed {
        publisher,
        resources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<ResourceCollection PubDate="2026-11-13T16:00:00Z" SchemaVersion="2.1"
    xmlns="http://schemas.microsoft.com/ts/2007/05/tswf">
  <Publisher LastUpdated="2026-11-13T16:00:00Z" Name="Remote Apps" ID="sessionhost.example.test">
    <Resources>
      <Resource ID="cpub-Notepad-Apps-CmsRdsh" Alias="Notepad" Title="Notepad"
          LastUpdated="2026-11-13T16:00:00Z" Type="RemoteApp" ShowByDefault="True">
        <Icons>
          <IconRaw FileType="Ico" FileURL="/RDWeb/Pages/rdp/cpub-Notepad-Apps-CmsRdsh.ico" />
          <Icon32 Dimensions="32x32" FileType="Png" FileURL="/RDWeb/Pages/rdp/cpub-Notepad-32.png" />
          <Icon64 Dimensions="64x64" FileType="Png" FileURL="/RDWeb/Pages/rdp/cpub-Notepad-64.png" />
        </Icons>
        <FileExtensions>
          <FileExtension Name=".txt" PrimaryHandler="True" />
        </FileExtensions>
        <Folders><Folder Name="/" /></Folders>
        <HostingTerminalServers>
          <HostingTerminalServer>
            <ResourceFile FileExtension=".rdp" URL="/RDWeb/Pages/rdp/cpub-Notepad-Apps-CmsRdsh.rdp" />
            <TerminalServerRef Ref="sessionhost.example.test" />
          </HostingTerminalServer>
        </HostingTerminalServers>
      </Resource>
      <Resource ID="cpub-Desk" Alias="Desk" Title="Desktop" Type="Desktop">
        <Icons><IconRaw FileType="Ico" FileURL="/desk.ico" /></Icons>
        <HostingTerminalServers>
          <HostingTerminalServer>
            <ResourceFile FileExtension=".rdp" URL="/desk.rdp" />
          </HostingTerminalServer>
        </HostingTerminalServers>
      </Resource>
      <Resource Title="No ID" Type="RemoteApp" />
    </Resources>
  </Publisher>
</ResourceCollection>"#;

    #[test]
    fn oversized_feed_is_rejected() {
        let xml=format!("<ResourceCollection><Publisher><Resources>{}</Resources></Publisher></ResourceCollection>","<Resource ID='x'/>".repeat(1025));
        assert!(matches!(parse(&xml), Err(FeedError::Protocol(_))));
    }

    #[test]
    fn reads_resources() {
        let feed = parse(FEED).unwrap();
        assert_eq!(feed.publisher, "Remote Apps");
        assert_eq!(feed.resources.len(), 2);
        let notepad = &feed.resources[0];
        assert_eq!(notepad.title, "Notepad");
        assert_eq!(notepad.kind, ResourceKind::RemoteApp);
        assert_eq!(
            notepad.rdp_url.as_deref(),
            Some("/RDWeb/Pages/rdp/cpub-Notepad-Apps-CmsRdsh.rdp")
        );
        assert_eq!(
            notepad.icon_url.as_deref(),
            Some("/RDWeb/Pages/rdp/cpub-Notepad-64.png")
        );
        assert_eq!(notepad.folders, ["/"]);
        assert_eq!(notepad.file_extensions, [".txt"]);
        let desk = &feed.resources[1];
        assert_eq!(desk.kind, ResourceKind::Desktop);
        assert_eq!(desk.icon_url.as_deref(), Some("/desk.ico"));
    }

    #[test]
    fn other_documents_are_not_feeds() {
        assert!(parse("<html><body>Sign in</body></html>").is_err());
        assert!(parse("not xml").is_err());
    }
}
