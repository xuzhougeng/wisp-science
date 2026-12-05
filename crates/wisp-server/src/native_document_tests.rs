//! Native document integration without network, credentials or real hosts.
use super::*;
use wisp_dto::notebook_preview::{DocumentFormat, DocumentSource, Part};

fn picture(path: &Path, red: u8) {
    let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([red, 0, 0, 255]));
    image.save(path).unwrap();
}
fn figure(parts: &[Part]) -> &[u8] {
    parts
        .iter()
        .find_map(|part| match part {
            Part::Html { images, .. } | Part::MarkdownImages { images, .. } => {
                images.first().map(|image| image.png.as_slice())
            }
            _ => None,
        })
        .expect("no figure")
}

#[tokio::test]
async fn native_document_project_images_resolve_relative_to_the_opened_document_and_owner() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let mut results = Vec::new();
    for (name, colour) in [("one", 40), ("two", 200)] {
        let project = temp.path().join(name);
        std::fs::create_dir_all(project.join("reports")).unwrap();
        std::fs::create_dir(project.join("fig")).unwrap();
        picture(&project.join("fig/图.png"), colour);
        let id = server.register_local_project(&project).await.unwrap();
        let source = DocumentSource::Project {
            project: id,
            path: "reports/page.html".into(),
        };
        let parts = server
            .rich_document_preview(
                source.clone(),
                DocumentFormat::Html,
                "<p>Saved page</p><img src='../fig/%E5%9B%BE.png?version=1'>".into(),
                false,
                Arc::default(),
            )
            .await
            .unwrap();
        let bytes = figure(&parts);
        let pixels = image::load_from_memory(bytes).unwrap().to_rgba8();
        assert_eq!(pixels.get_pixel(0, 0).0[0], colour);
        results.push(bytes.to_vec());
        let book = json!({"cells":[{"cell_type":"markdown","source":"![plot](../fig/图.png)"}]})
            .to_string();
        let parts = server
            .rich_document_preview(
                source,
                DocumentFormat::Notebook,
                book,
                false,
                Arc::default(),
            )
            .await
            .unwrap();
        assert_eq!(figure(&parts), results.last().unwrap());
    }
    assert_ne!(results[0], results[1]);
    server.shutdown().await;
}

#[tokio::test]
async fn native_document_closed_readers_and_unavailable_hosts_keep_text_and_image_fallbacks() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = temp.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    picture(&folder.join("plot.png"), 100);
    let id = server.register_local_project(&folder).await.unwrap();
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let parts = server
        .rich_document_preview(
            DocumentSource::Project {
                project: id,
                path: "page.html".into(),
            },
            DocumentFormat::Html,
            "<p>Saved text</p><img src='plot.png' alt='plot'>".into(),
            false,
            cancelled,
        )
        .await
        .unwrap();
    assert!(
        matches!(&parts[0], Part::Html {images,text,..} if images.is_empty() && text.contains("Saved text") && text.contains("[plot]"))
    );
    let parts = server
        .rich_document_preview(
            DocumentSource::Ssh {
                alias: "not-registered".into(),
                path: "/work/page.html".into(),
            },
            DocumentFormat::Html,
            "<p>Remote text</p><img src='plot.png' alt='remote plot'>".into(),
            false,
            Arc::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(&parts[0], Part::Html {images,text,..} if images.is_empty() && text.contains("[remote plot]"))
    );
    assert!(parts.iter().any(|part| matches!(part, Part::Notice { .. })));
    server.shutdown().await;
}

#[path = "../../../contracts/workbook-preview/v1/fixture.rs"]
mod workbook_fixture;

#[tokio::test]
async fn native_document_absolute_images_stay_with_the_captured_project_and_never_read_local_for_ssh(
) {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&two).unwrap();
    picture(&one.join("图 1.png"), 43);
    let project = server.register_local_project(&one).await.unwrap();
    let other = server.register_local_project(&two).await.unwrap();
    let uri = url::Url::from_file_path(one.join("图 1.png")).unwrap();
    let absolute = one.join("图 1.png").to_string_lossy().replace('\\', "/");
    let snapshot = format!(
        "<p>Opened snapshot</p><img src='{uri}' alt='uri'><img src='{absolute}' alt='absolute'>"
    );
    std::fs::write(one.join("page.html"), &snapshot).unwrap();
    let owner = DocumentSource::Project {
        project,
        path: "page.html".into(),
    };
    let parts = server
        .rich_document_preview(
            owner.clone(),
            DocumentFormat::Html,
            snapshot.clone(),
            false,
            Arc::default(),
        )
        .await
        .unwrap();
    let Part::Html { text, images, .. } = &parts[0] else {
        panic!()
    };
    assert_eq!(images.len(), 1);
    assert_eq!(text.matches(&images[0].uri).count(), 2);
    assert_eq!(
        image::load_from_memory(&images[0].png)
            .unwrap()
            .to_rgba8()
            .get_pixel(0, 0)
            .0[0],
        43
    );
    for source in [
        DocumentSource::Project {
            project: other,
            path: "page.html".into(),
        },
        DocumentSource::Ssh {
            alias: "not-registered".into(),
            path: "/work/page.html".into(),
        },
    ] {
        let parts = server
            .rich_document_preview(
                source,
                DocumentFormat::Html,
                snapshot.clone(),
                false,
                Arc::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(&parts[0], Part::Html {text,images,..} if images.is_empty() && text.contains("Opened snapshot") && text.contains("absolute"))
        );
        assert!(parts.iter().any(|part| matches!(part, Part::Notice { .. })));
    }
    let parts = server
        .rich_document_preview(
            owner,
            DocumentFormat::Html,
            snapshot.clone(),
            false,
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
        .await
        .unwrap();
    assert!(matches!(&parts[0], Part::Html {images,..} if images.is_empty()));
    assert_eq!(
        std::fs::read_to_string(one.join("page.html")).unwrap(),
        snapshot
    );
    server.shutdown().await;
}

#[tokio::test]
async fn native_document_absolute_images_reject_metadata_and_canonical_escapes() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(root.join(".wisp")).unwrap();
    picture(&root.join(".wisp/private.png"), 71);
    picture(&temp.path().join("outside.png"), 211);
    let project = server.register_local_project(&root).await.unwrap();
    let mut paths = vec![
        root.join(".wisp/private.png"),
        temp.path().join("outside.png"),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            temp.path().join("outside.png"),
            root.join("outside-link.png"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            root.join(".wisp/private.png"),
            root.join("metadata-link.png"),
        )
        .unwrap();
        paths.extend([
            root.join("outside-link.png"),
            root.join("metadata-link.png"),
        ]);
    }
    // Keep the same path collection on Windows without requiring symlink privileges.
    paths.push(root.join("missing.png"));
    let snapshot: String = paths
        .iter()
        .map(|path| {
            format!(
                "<img src='{}' alt='refused'>",
                url::Url::from_file_path(path).unwrap()
            )
        })
        .collect();
    let parts = server
        .rich_document_preview(
            DocumentSource::Project {
                project,
                path: "page.html".into(),
            },
            DocumentFormat::Html,
            snapshot,
            false,
            Arc::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(&parts[0], Part::Html {text,images,..} if images.is_empty() && text.matches("refused").count() == paths.len())
    );
    assert!(parts.iter().any(|part| matches!(part, Part::Notice { .. })));
    server.shutdown().await;
}

#[tokio::test]
async fn native_document_http_images_use_mocked_redirects_and_keep_the_captured_source() {
    use crate::native_document::http_images::{Response, Transport};
    struct Images {
        calls: Arc<std::sync::Mutex<Vec<String>>>,
        png: Vec<u8>,
    }
    #[async_trait::async_trait]
    impl Transport for Images {
        async fn get(&mut self, url: &url::Url) -> anyhow::Result<Response> {
            self.calls.lock().unwrap().push(url.to_string());
            let (status, location, bytes) = match url.path() {
                "/signed" => (
                    302,
                    Some("https://cdn.invalid/download?sig=a%2Fb+%3D".into()),
                    vec![],
                ),
                "/download" => (200, None, self.png.clone()),
                "/bad" => (200, None, b"<html>login</html>".to_vec()),
                _ => panic!("unexpected image request: {url}"),
            };
            Ok(Response {
                status,
                location,
                length: Some(bytes.len() as u64),
                partial: false,
                body: Box::pin(futures_util::stream::iter([Ok(bytes)])),
            })
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(root.join("reports")).unwrap();
    picture(&root.join("plot.png"), 71);
    // The opened snapshot must be used even when the file on disk has changed.
    std::fs::write(
        root.join("reports/page.html"),
        "<img src='https://never.invalid/new'>",
    )
    .unwrap();
    let project = server.register_local_project(&root).await.unwrap();
    let png = std::fs::read(root.join("plot.png")).unwrap();
    let calls = Arc::new(std::sync::Mutex::new(vec![]));
    let sources = [
        DocumentSource::Project {
            project,
            path: "reports/page.html".into(),
        },
        DocumentSource::Ssh {
            alias: "not-registered".into(),
            path: "/work/page.html".into(),
        },
    ];
    let snapshot = "<p>Opened snapshot</p><img src='https://images.invalid/signed?sig=x%2Fy+%3D#one'><img src='https://images.invalid/signed?sig=x%2Fy+%3D#two'><img src='https://images.invalid/bad' alt='login'><img src='https://images.invalid/bad#again' alt='login again'><img src='../plot.png' alt='local'><script>\"<img src='https://never.invalid/script'>\"</script>";
    for source in sources {
        let local = matches!(&source, DocumentSource::Project { .. });
        let parts = server
            .rich_document_preview_with_http(
                source.clone(),
                DocumentFormat::Html,
                snapshot.into(),
                false,
                Arc::default(),
                Some(Box::new(Images {
                    calls: calls.clone(),
                    png: png.clone(),
                })),
            )
            .await
            .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "https://images.invalid/signed?sig=x%2Fy+%3D",
                "https://cdn.invalid/download?sig=a%2Fb+%3D",
                "https://images.invalid/bad",
            ]
        );
        let Part::Html { text, images, .. } = &parts[0] else {
            panic!()
        };
        assert_eq!(images.len(), if local { 2 } else { 1 });
        assert_eq!(text.matches(&images[0].uri).count(), 2);
        assert!(text.contains("Opened snapshot") && text.contains("login again"));
        for image in images {
            assert_eq!(
                image::load_from_memory(&image.png)
                    .unwrap()
                    .to_rgba8()
                    .get_pixel(0, 0)
                    .0[0],
                71
            );
        }
        calls.lock().unwrap().clear();
        let cancelled = server
            .rich_document_preview_with_http(
                source,
                DocumentFormat::Html,
                snapshot.into(),
                false,
                Arc::new(std::sync::atomic::AtomicBool::new(true)),
                Some(Box::new(Images {
                    calls: calls.clone(),
                    png: png.clone(),
                })),
            )
            .await
            .unwrap();
        assert!(matches!(&cancelled[0], Part::Html {images,..} if images.is_empty()));
        assert!(calls.lock().unwrap().is_empty());
    }
    server.shutdown().await;
}

#[tokio::test]
async fn native_document_http_failed_reads_exhaust_the_shared_file_budget() {
    use crate::native_document::http_images::{Response, Transport};
    struct Oversize(Arc<std::sync::atomic::AtomicUsize>);
    #[async_trait::async_trait]
    impl Transport for Oversize {
        async fn get(&mut self, _: &url::Url) -> anyhow::Result<Response> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(Response {
                status: 200,
                location: None,
                length: None,
                partial: false,
                body: Box::pin(futures_util::stream::iter([Ok(vec![
                    0;
                    wisp_dto::notebook_preview::MAX_SOURCE_BYTES
                        as usize
                        + 1
                ])])),
            })
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    picture(&root.join("plot.png"), 71);
    let project = server.register_local_project(&root).await.unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let parts = server.rich_document_preview_with_http(
        DocumentSource::Project {project, path: "page.html".into()}, DocumentFormat::Html,
        "<img src='https://images.invalid/large' alt='large'><img src='plot.png' alt='local'><img src='https://images.invalid/next' alt='next'>".into(),
        false, Arc::default(), Some(Box::new(Oversize(calls.clone()))),
    ).await.unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(
        matches!(&parts[0], Part::Html {images,text,..} if images.is_empty() && text.contains("large") && text.contains("local") && text.contains("next"))
    );
    assert!(parts.iter().any(|part| matches!(part, Part::Notice { .. })));
    server.shutdown().await;
}

#[tokio::test]
async fn native_document_notebooks_never_use_the_http_transport() {
    use crate::native_document::http_images::{Response, Transport};
    struct NoRequests;
    #[async_trait::async_trait]
    impl Transport for NoRequests {
        async fn get(&mut self, _: &url::Url) -> anyhow::Result<Response> {
            panic!("saved notebooks must not fetch network images")
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let source = json!({"cells":[
        {"cell_type":"markdown","source":"![Markdown](https://images.invalid/markdown)"},
        {"cell_type":"code","outputs":[{"output_type":"display_data","data":{"text/html":"<img src='https://images.invalid/html' alt='HTML'>"}}]}
    ]}).to_string();
    let parts = server
        .rich_document_preview_with_http(
            DocumentSource::Ssh {
                alias: "not-registered".into(),
                path: "/work/book.ipynb".into(),
            },
            DocumentFormat::Notebook,
            source,
            false,
            Arc::default(),
            Some(Box::new(NoRequests)),
        )
        .await
        .unwrap();
    assert!(parts
        .iter()
        .any(|part| matches!(part, Part::Markdown {text} if text.contains("Markdown"))));
    assert!(parts.iter().any(|part| matches!(part, Part::Html {text,images,..} if text.contains("HTML") && images.is_empty())));
    server.shutdown().await;
}

#[tokio::test]
async fn workbook_project_preview_is_typed_bounded_and_project_scoped() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = temp.path().join("workbook-project");
    std::fs::create_dir(&folder).unwrap();
    let bytes = workbook_fixture::basic();
    std::fs::write(folder.join("结果.XLSX"), &bytes).unwrap();
    std::fs::write(temp.path().join("outside.xlsx"), &bytes).unwrap();
    std::fs::write(folder.join("broken.xlsx"), b"invalid workbook").unwrap();
    std::fs::File::create(folder.join("large.xlsx"))
        .unwrap()
        .set_len(wisp_dto::workbook_preview::MAX_SOURCE_BYTES + 1)
        .unwrap();
    let project = server.register_local_project(&folder).await.unwrap();
    let book = server
        .workbook_preview(&project, "结果.XLSX")
        .await
        .unwrap();
    assert_eq!(book.sheets.len(), 2);
    assert_eq!(
        book.sheets[0].cell(0, 2).unwrap().formula.as_deref(),
        Some("SUM(C2:C3)")
    );
    assert_eq!(book.sheets[0].links.len(), 1);
    assert!(server
        .workbook_preview(&project, "../outside.xlsx")
        .await
        .is_err());
    assert!(server
        .workbook_preview("unknown-project", "结果.XLSX")
        .await
        .is_err());
    assert!(server
        .workbook_preview(&project, "broken.xlsx")
        .await
        .is_err());
    assert!(server
        .workbook_preview(&project, "large.xlsx")
        .await
        .unwrap_err()
        .to_string()
        .contains("32 MiB"));
    assert!(server
        .workbook_preview(&project, "table.csv")
        .await
        .unwrap_err()
        .to_string()
        .contains("Unsupported"));
    assert_eq!(std::fs::read(folder.join("结果.XLSX")).unwrap(), bytes);
    server.shutdown().await;
}

#[tokio::test]
async fn workbook_formats_project_preview_preserves_number_formats_and_source() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = temp.path().join("formatted-project");
    std::fs::create_dir(&folder).unwrap();
    let bytes = workbook_fixture::formatted();
    std::fs::write(folder.join("formats.xlsx"), &bytes).unwrap();
    let project = server.register_local_project(&folder).await.unwrap();
    let book = server
        .workbook_preview(&project, "formats.xlsx")
        .await
        .unwrap();
    assert_eq!(book.sheets[0].cell(0, 1).unwrap().text, "$1,234.50");
    assert_eq!(book.sheets[0].cell(0, 7).unwrap().text, "2023-03-15");
    assert_eq!(book.sheets[0].cell(1, 0).unwrap().text, "25.00%");
    assert_eq!(std::fs::read(folder.join("formats.xlsx")).unwrap(), bytes);
    server.shutdown().await;
}

#[path = "../../../contracts/workbook-preview/v1/ods_fixture.rs"]
mod ods_fixture;

#[path = "../../../contracts/rich-document/v1/fixture.rs"]
mod office_fixture;

#[tokio::test]
async fn office_images_project_preview_keeps_pictures_and_enforces_file_scope() {
    use wisp_dto::notebook_preview::Part;
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = temp.path().join("office");
    std::fs::create_dir(&folder).unwrap();
    let project = server.register_local_project(&folder).await.unwrap();
    for (name, bytes) in [
        ("paper.DOCX", office_fixture::docx()),
        ("talk.pptx", office_fixture::pptx()),
        ("paper.odt", office_fixture::odf(false)),
        ("talk.odp", office_fixture::odf(true)),
        ("paper.rtf", office_fixture::rtf()),
        ("paper.epub", office_fixture::epub()),
    ] {
        std::fs::write(folder.join(name), &bytes).unwrap();
        std::fs::write(temp.path().join(name), &bytes).unwrap();
        let parts = server.rich_file_preview(&project, name).await.unwrap();
        assert!(
            parts
                .iter()
                .any(|part| matches!(part, Part::Html{images,..} if images.len()==1)),
            "{name}"
        );
        assert_eq!(std::fs::read(folder.join(name)).unwrap(), bytes);
        assert!(server
            .rich_file_preview(&project, &format!("../{name}"))
            .await
            .is_err());
    }
    std::fs::write(folder.join("bad.docx"), b"broken").unwrap();
    assert!(server
        .rich_file_preview(&project, "bad.docx")
        .await
        .is_err());
    std::fs::File::create(folder.join("large.docx"))
        .unwrap()
        .set_len(wisp_dto::notebook_preview::MAX_SOURCE_BYTES + 1)
        .unwrap();
    assert!(server
        .rich_file_preview(&project, "large.docx")
        .await
        .unwrap_err()
        .to_string()
        .contains("32 MiB"));
    assert!(server
        .rich_file_preview("unknown", "paper.docx")
        .await
        .is_err());
    assert!(server
        .rich_file_preview(&project, "file.pdf")
        .await
        .is_err());
    server.shutdown().await;
}

#[tokio::test]
async fn workbook_binary_project_previews_are_typed_and_project_scoped() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = temp.path().join("binary-project");
    std::fs::create_dir(&folder).unwrap();
    let project = server.register_local_project(&folder).await.unwrap();
    for (name, bytes) in [
        (
            "结果.XLS",
            include_bytes!("../../../contracts/workbook-preview/v1/binary.xls").as_slice(),
        ),
        (
            "结果.XLSB",
            include_bytes!("../../../contracts/workbook-preview/v1/binary.xlsb").as_slice(),
        ),
    ] {
        std::fs::write(folder.join(name), bytes).unwrap();
        std::fs::write(temp.path().join(name), bytes).unwrap();
        let book = server.workbook_preview(&project, name).await.unwrap();
        assert_eq!(book.sheets.len(), 2);
        assert_eq!(
            book.sheets[0].cell(3, 3).unwrap().formula.as_deref(),
            Some("B4+1")
        );
        assert_eq!(book.sheets[0].links.len(), 1);
        assert!(server
            .workbook_preview(&project, &format!("../{name}"))
            .await
            .is_err());
        assert_eq!(std::fs::read(folder.join(name)).unwrap(), bytes);
        std::fs::write(folder.join(name), b"corrupt workbook").unwrap();
        assert!(server.workbook_preview(&project, name).await.is_err());
    }
    server.shutdown().await;
}

#[tokio::test]
async fn workbook_ods_project_preview_uses_the_same_typed_native_service() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = temp.path().join("ods-project");
    std::fs::create_dir(&folder).unwrap();
    let bytes = ods_fixture::basic();
    std::fs::write(folder.join("分析.ODS"), &bytes).unwrap();
    let project = server.register_local_project(&folder).await.unwrap();
    let book = server.workbook_preview(&project, "分析.ODS").await.unwrap();
    assert_eq!(book.sheets[0].name, "结果 & Plan");
    assert_eq!(book.sheets[0].cell(0, 3).unwrap().text, "5.00");
    assert_eq!(
        book.sheets[0].cell(0, 3).unwrap().formula.as_deref(),
        Some("of:=SUM([.B1:.C1])")
    );
    assert_eq!(book.sheets[0].links.len(), 1);
    assert_eq!(std::fs::read(folder.join("分析.ODS")).unwrap(), bytes);
    std::fs::write(folder.join("invalid.ods"), ods_fixture::ods("<broken>")).unwrap();
    assert!(server
        .workbook_preview(&project, "invalid.ods")
        .await
        .is_err());
    server.shutdown().await;
}

#[tokio::test]
async fn workbook_ods_styles_project_preview_preserves_formatting_and_source() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let folder = temp.path().join("ods-formatted");
    std::fs::create_dir(&folder).unwrap();
    let bytes = ods_fixture::formatted();
    std::fs::write(folder.join("formats.ods"), &bytes).unwrap();
    let project = server.register_local_project(&folder).await.unwrap();
    let book = server
        .workbook_preview(&project, "formats.ods")
        .await
        .unwrap();
    assert_eq!(book.sheets[0].cell(0, 1).unwrap().text, "$1,234.50");
    assert_eq!(book.sheets[0].cell(0, 5).unwrap().text, "2026-12-05 08:30");
    assert_eq!(book.sheets[0].cell(1, 1).unwrap().text, "1,25 µg (saved)");
    assert_eq!(std::fs::read(folder.join("formats.ods")).unwrap(), bytes);
    server.shutdown().await;
}

fn shared_row(text: &str) -> wisp_dto::native_conversations::ShareRow {
    wisp_dto::native_conversations::ShareRow {
        role: "assistant".into(),
        text: text.into(),
    }
}

#[tokio::test]
async fn share_content_http_uses_mocked_streams_and_never_reloads_literal_or_cached_sources() {
    use crate::native_document::http_images::{Response, Transport};
    struct Images {
        calls: Arc<std::sync::Mutex<Vec<String>>>,
        png: Vec<u8>,
    }
    #[async_trait::async_trait]
    impl Transport for Images {
        async fn get(&mut self, url: &url::Url) -> anyhow::Result<Response> {
            self.calls.lock().unwrap().push(url.to_string());
            let (status, location, bytes) = match url.path() {
                "/signed" => (
                    302,
                    Some("https://cdn.invalid/download?sig=a%2Fb+%3D".into()),
                    vec![],
                ),
                "/download" => (200, None, self.png.clone()),
                "/bad" => (200, None, b"<html>Login</html>".to_vec()),
                _ => panic!("unselected or literal resource fetched: {url}"),
            };
            Ok(Response {
                status,
                location,
                length: Some(bytes.len() as u64),
                partial: false,
                body: Box::pin(futures_util::stream::iter([Ok(bytes)])),
            })
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    picture(&root.join("plot.png"), 71);
    let project = server.register_local_project(&root).await.unwrap();
    let png = std::fs::read(root.join("plot.png")).unwrap();
    let calls = Arc::new(std::sync::Mutex::new(vec![]));
    let rows = vec![
        wisp_dto::native_conversations::ShareRow { role: "user".into(), text: "![literal](https://images.invalid/private)".into() },
        shared_row("![one](https://images.invalid/signed?sig=x%2Fy+%3D#v1) ![same](https://images.invalid/signed?sig=x%2Fy+%3D#v2) ![missing](https://images.invalid/bad) ![failed again](https://images.invalid/bad#v2)\n\n`![code](https://images.invalid/private)`"),
    ];
    let share = server
        .prepare_share_with_http(
            &project,
            rows.clone(),
            Arc::default(),
            Some(Box::new(Images {
                calls: calls.clone(),
                png: png.clone(),
            })),
        )
        .await
        .unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "https://images.invalid/signed?sig=x%2Fy+%3D",
            "https://cdn.invalid/download?sig=a%2Fb+%3D",
            "https://images.invalid/bad"
        ]
    );
    assert_eq!(share.images.len(), 1);
    assert_eq!(share.rows[0].text, rows[0].text);
    assert_eq!(share.rows[1].text.matches(&share.images[0].uri).count(), 2);
    assert!(share.rows[1].text.contains("missing") && share.rows[1].text.contains("failed again"));
    assert_eq!(
        image::load_from_memory(&share.images[0].png)
            .unwrap()
            .to_rgba8()
            .get_pixel(0, 0)
            .0[0],
        71
    );
    calls.lock().unwrap().clear();
    let cancelled = server
        .prepare_share_with_http(
            &project,
            rows,
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
            Some(Box::new(Images {
                calls: calls.clone(),
                png,
            })),
        )
        .await
        .unwrap();
    assert!(cancelled.images.is_empty());
    assert!(calls.lock().unwrap().is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn share_content_http_failed_reads_consume_the_whole_export_budget() {
    use crate::native_document::http_images::{Response, Transport};
    struct Oversize(Arc<std::sync::atomic::AtomicUsize>);
    #[async_trait::async_trait]
    impl Transport for Oversize {
        async fn get(&mut self, _: &url::Url) -> anyhow::Result<Response> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(Response {
                status: 200,
                location: None,
                length: None,
                partial: false,
                body: Box::pin(futures_util::stream::iter([Ok(vec![
                    0;
                    wisp_dto::notebook_preview::MAX_SOURCE_BYTES
                        as usize
                        + 1
                ])])),
            })
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let project = server.register_local_project(&root).await.unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let share = server
        .prepare_share_with_http(
            &project,
            vec![shared_row(
                "![large](https://images.invalid/large) ![next](https://images.invalid/next)",
            )],
            Arc::default(),
            Some(Box::new(Oversize(calls.clone()))),
        )
        .await
        .unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(share.images.is_empty());
    assert!(share.rows[0].text.contains("large") && share.rows[0].text.contains("next"));
    assert!(!share.notices.is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn share_content_uses_its_captured_project_and_supplied_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let mut images = Vec::new();
    for (name, color) in [("one", 40), ("two", 220)] {
        let root = temp.path().join(name);
        std::fs::create_dir(&root).unwrap();
        picture(&root.join("图.png"), color);
        let project = server.register_local_project(&root).await.unwrap();
        let prepared = server
            .prepare_share_content(
                &project,
                vec![shared_row("Saved snapshot ![图](%E5%9B%BE.png?rev=1)")],
                Arc::default(),
            )
            .await
            .unwrap();
        assert_eq!(prepared.images.len(), 1);
        assert!(prepared.rows[0].text.starts_with("Saved snapshot"));
        let pixels = image::load_from_memory(&prepared.images[0].png)
            .unwrap()
            .to_rgba8();
        assert_eq!(pixels.get_pixel(0, 0).0[0], color);
        images.push(prepared.images[0].png.clone());
    }
    assert_ne!(images[0], images[1]);
    assert!(server
        .prepare_share_content("missing", vec![shared_row("text")], Arc::default())
        .await
        .is_err());
    server.shutdown().await;
}

#[tokio::test]
async fn share_content_rejects_escaping_metadata_and_cancelled_reads_with_alternatives() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    picture(&temp.path().join("outside.png"), 17);
    picture(&root.join("plot.png"), 99);
    std::fs::create_dir(root.join(".wisp")).unwrap();
    picture(&root.join(".wisp/secret.png"), 55);
    let project = server.register_local_project(&root).await.unwrap();
    let prepared = server.prepare_share_content(&project, vec![shared_row("![outside](../outside.png) ![metadata](.wisp/secret.png) ![network](ftp://example.invalid/remote.png)")], Arc::default()).await.unwrap();
    assert!(prepared.images.is_empty());
    assert!(!prepared.notices.is_empty());
    for alt in ["outside", "metadata", "network"] {
        assert!(prepared.rows[0].text.contains(alt));
    }
    let prepared = server
        .prepare_share_content(
            &project,
            vec![shared_row("Retained text ![cancelled](plot.png)")],
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
        .await
        .unwrap();
    assert!(prepared.images.is_empty());
    assert!(prepared.rows[0].text.contains("Retained text"));
    assert!(!prepared.notices.is_empty());
    server.shutdown().await;
}

#[tokio::test]
async fn share_content_absolute_files_stay_with_the_captured_project_and_keep_source_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let one = temp.path().join("one");
    let two = temp.path().join("two");
    std::fs::create_dir(&one).unwrap();
    std::fs::create_dir(&two).unwrap();
    picture(&one.join("图 1.png"), 47);
    picture(&two.join("图 1.png"), 201);
    let project = server.register_local_project(&one).await.unwrap();
    let other = server.register_local_project(&two).await.unwrap();
    let uri = url::Url::from_file_path(one.join("图 1.png")).unwrap();
    let absolute = one.join("图 1.png").to_string_lossy().replace('\\', "/");
    let source = format!(
        "<p>Saved content</p><img src='{uri}' alt='uri'><img src='{absolute}' alt='absolute'>"
    );
    let prepared = server
        .prepare_share_content(&project, vec![shared_row(&source)], Arc::default())
        .await
        .unwrap();
    assert_eq!(prepared.images.len(), 1);
    assert_eq!(
        prepared.rows[0]
            .text
            .matches(&prepared.images[0].uri)
            .count(),
        2
    );
    assert_eq!(prepared.notices, ["Shared content HTML is static: scripts, interactive controls, and styles are not supported."]);
    assert_eq!(
        image::load_from_memory(&prepared.images[0].png)
            .unwrap()
            .to_rgba8()
            .get_pixel(0, 0)
            .0[0],
        47
    );
    let refused = server
        .prepare_share_content(&other, vec![shared_row(&source)], Arc::default())
        .await
        .unwrap();
    assert!(refused.images.is_empty());
    assert!(!refused.notices.is_empty());
    assert!(
        refused.rows[0].text.contains("Saved content") && refused.rows[0].text.contains("absolute")
    );
    assert_eq!(
        image::open(one.join("图 1.png"))
            .unwrap()
            .to_rgba8()
            .get_pixel(0, 0)
            .0[0],
        47
    );
    server.shutdown().await;
}

#[tokio::test]
async fn share_content_absolute_metadata_cancel_and_unknown_ssh_keep_alternatives() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::open_with_models(config(temp.path()), models(Arc::default(), false))
        .await
        .unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir_all(root.join(".wisp")).unwrap();
    picture(&root.join("plot.png"), 99);
    picture(&root.join(".wisp/secret.png"), 55);
    let project = server.register_local_project(&root).await.unwrap();
    let secret = url::Url::from_file_path(root.join(".wisp/secret.png")).unwrap();
    let prepared = server
        .prepare_share_content(
            &project,
            vec![shared_row(&format!(
                "![metadata]({secret}) ![unknown](ssh://not-saved/work/plot.png)"
            ))],
            Arc::default(),
        )
        .await
        .unwrap();
    assert!(prepared.images.is_empty());
    assert!(!prepared.notices.is_empty());
    assert!(
        prepared.rows[0].text.contains("metadata") && prepared.rows[0].text.contains("unknown")
    );
    let uri = url::Url::from_file_path(root.join("plot.png")).unwrap();
    let cancelled = server
        .prepare_share_content(
            &project,
            vec![shared_row(&format!("![cancelled]({uri})"))],
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
        .await
        .unwrap();
    assert!(cancelled.images.is_empty());
    assert!(cancelled.rows[0].text.contains("cancelled"));
    #[cfg(unix)]
    {
        let outside = temp.path().join("outside.png");
        picture(&outside, 17);
        let linked = root.join("link.png");
        std::os::unix::fs::symlink(&outside, &linked).unwrap();
        let uri = url::Url::from_file_path(linked).unwrap();
        let linked = server
            .prepare_share_content(
                &project,
                vec![shared_row(&format!("![symlink]({uri})"))],
                Arc::default(),
            )
            .await
            .unwrap();
        assert!(linked.images.is_empty());
    }
    server.shutdown().await;
}
