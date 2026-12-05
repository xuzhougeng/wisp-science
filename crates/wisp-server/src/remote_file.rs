//! One file of an SSH host, read for the Files tab to show, the way the
//! WebView desktop's preview reads it (`read_remote_file` in
//! `src-tauri/src/file_browser.rs`): text as its first megabyte with the
//! file's whole size, a picture whole up to the remote preview cap (32 MB),
//! refused on the host when it is larger. The scripts, their quoting and
//! the reading of their answers are `wisp_runs::remote_file`, shared with
//! the WebView. Nothing is kept: the bytes go to the window and no further,
//! so a preview is not a copy into the project.

use std::path::Path;
use wisp_runs::mime::{is_text_preview_bytes, mime_for_path};
use wisp_runs::remote_file::{
    read_remote_file_whole, read_remote_text_head, RemoteRunner, REMOTE_FILE_MAX_BYTES,
};

/// What a text preview reads of a file: its first megabyte, as the
/// WebView's text, code and table previews do.
pub const TEXT_HEAD: u64 = 1024 * 1024;

/// A file of a host, as far as it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteFile {
    pub alias: String,
    pub path: String,
    /// Its size on the host, when that is known.
    pub size: Option<u64>,
    pub body: RemoteFileBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteFileBody {
    /// Text, cut to its first megabyte when `truncated`.
    Text {
        text: String,
        truncated: bool,
    },
    Pdf(Vec<u8>),
    Document(String),
    RichDocument(Vec<wisp_dto::notebook_preview::Part>),
    Workbook(wisp_dto::workbook_preview::Workbook),
    /// A picture, whole.
    Picture {
        content_type: String,
        bytes: Vec<u8>,
    },
    /// A picture larger than a preview fetches; nothing was fetched.
    TooLarge {
        limit: u64,
    },
    /// Not text and not a picture: copy it here to look at it.
    NotShown,
}

/// What is fetched of a file before anything is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// The whole picture, of this content type.
    Picture(&'static str),
    Pdf,
    Document,
    Notebook,
    Html,
    /// Nothing: the picture is larger than this.
    TooLarge(u64),
    /// Its first megabyte, to see whether it is text.
    Head,
    /// Nothing: no bytes of it could be shown here.
    NotShown,
}

/// What to fetch of `path`, whose size the folder listing said, when it
/// did. A picture by its name is fetched whole; a kind whose bytes are
/// never text (a PDF, an Office file, an archive by its name) is not
/// fetched at all; anything else has its head read.
pub(crate) fn plan(path: &str, listed_size: Option<u64>) -> Plan {
    let path = Path::new(path);
    let mime = mime_for_path(path);
    let whole = if let Some(kind) = crate::desktop::image_type(path) {
        Some(Plan::Picture(kind))
    } else if mime == "application/pdf" {
        Some(Plan::Pdf)
    } else if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ipynb"))
    {
        Some(Plan::Notebook)
    } else if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "html" | "htm" | "xhtml"))
    {
        Some(Plan::Html)
    } else if wisp_tools::read::has_document_preview(path) {
        Some(Plan::Document)
    } else {
        None
    };
    if let Some(whole) = whole {
        return match listed_size {
            Some(size) if size > REMOTE_FILE_MAX_BYTES => Plan::TooLarge(REMOTE_FILE_MAX_BYTES),
            _ => whole,
        };
    }
    // A text kind is text whatever its bytes; an unnamed one is when its
    // bytes are UTF-8, which the empty head is.
    if is_text_preview_bytes(mime, b"")
        && !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        Plan::Head
    } else {
        Plan::NotShown
    }
}

/// Reads `path` of `context`'s host through `runner`, as [`plan`] says.
/// The host must already have been found ready for work.
pub(crate) fn fetch(
    alias: &str,
    context: &wisp_store::ExecutionContext,
    path: &str,
    listed_size: Option<u64>,
    runner: &mut dyn RemoteRunner,
) -> Result<RemoteFile, String> {
    let (size, body) = match plan(path, listed_size) {
        Plan::NotShown => (listed_size, RemoteFileBody::NotShown),
        Plan::TooLarge(limit) => (listed_size, RemoteFileBody::TooLarge { limit }),
        whole @ (Plan::Picture(_) | Plan::Pdf | Plan::Document | Plan::Notebook | Plan::Html) => {
            let bytes = read_remote_file_whole(context, path, REMOTE_FILE_MAX_BYTES, runner)?;
            let size = bytes.len() as u64;
            let body = match whole {
                Plan::Pdf => RemoteFileBody::Pdf(bytes),
                Plan::Notebook => RemoteFileBody::Text {
                    text: String::from_utf8(bytes).map_err(|_| "Notebook is not UTF-8 text")?,
                    truncated: false,
                },
                Plan::Html => RemoteFileBody::Text {
                    text: String::from_utf8(bytes).map_err(|_| "HTML page is not UTF-8 text")?,
                    truncated: false,
                },
                Plan::Document => document_body(path, &bytes)?,
                Plan::Picture(content_type) => RemoteFileBody::Picture {
                    content_type: content_type.to_owned(),
                    bytes,
                },
                _ => unreachable!(),
            };
            (Some(size), body)
        }
        Plan::Head => {
            let (head, total) = read_remote_text_head(context, path, TEXT_HEAD, runner)?;
            let body = if is_text_preview_bytes(mime_for_path(Path::new(path)), &head) {
                RemoteFileBody::Text {
                    truncated: total > head.len() as u64,
                    text: String::from_utf8_lossy(&head).into_owned(),
                }
            } else {
                RemoteFileBody::NotShown
            };
            (Some(total), body)
        }
    };
    Ok(RemoteFile {
        alias: alias.to_owned(),
        path: path.to_owned(),
        size,
        body,
    })
}

fn document_body(path: &str, bytes: &[u8]) -> Result<RemoteFileBody, String> {
    #[cfg(feature = "svg")]
    if wisp_app::document_preview::is_supported(path) {
        return wisp_app::document_preview::read(path, bytes)
            .map(RemoteFileBody::RichDocument)
            .map_err(|error| error.to_string());
    }
    #[cfg(feature = "svg")]
    if wisp_app::workbook::is_workbook(path) {
        return wisp_app::workbook::read(bytes)
            .map(RemoteFileBody::Workbook)
            .map_err(|error| error.to_string());
    }
    Ok(RemoteFileBody::Document(
        crate::Server::document_text(Path::new(path), bytes)
            .map_err(|error| error.to_string())?
            .ok_or("Unsupported document format")?,
    ))
}

#[cfg(all(test, feature = "svg"))]
#[path = "../../../contracts/workbook-preview/v1/fixture.rs"]
mod workbook_fixture;

#[cfg(all(test, feature = "svg"))]
#[path = "../../../contracts/workbook-preview/v1/ods_fixture.rs"]
mod ods_fixture;

#[cfg(all(test, feature = "svg"))]
#[path = "../../../contracts/rich-document/v1/fixture.rs"]
mod office_fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use wisp_runs::remote_file::{
        remote_file_script, remote_text_file_script, RemoteCommand, RemoteOutput,
    };

    struct Answers {
        outputs: Vec<RemoteOutput>,
        asked: Vec<RemoteCommand>,
    }

    impl RemoteRunner for Answers {
        fn run(&mut self, command: &RemoteCommand) -> Result<RemoteOutput, String> {
            self.asked.push(command.clone());
            assert!(!self.outputs.is_empty(), "asked more than was answered");
            Ok(self.outputs.remove(0))
        }
    }

    fn answering(stdout: &[u8]) -> Answers {
        Answers {
            outputs: vec![RemoteOutput {
                status: 0,
                stdout: stdout.to_vec(),
                stderr: String::new(),
            }],
            asked: Vec::new(),
        }
    }

    /// A key-signed host whose key is a temporary file: nothing of the
    /// user's is read, and the fake runner means nothing connects.
    fn host(dir: &tempfile::TempDir) -> wisp_store::ExecutionContext {
        let key = dir.path().join("id_test");
        std::fs::write(&key, b"test-key\n").unwrap();
        let mut context = wisp_store::ExecutionContext::new("ssh:gpu", "gpu").unwrap();
        context.config_json = serde_json::json!({
            "alias": "gpu.example",
            "user": "lab",
            "identity_file": key.to_string_lossy(),
        })
        .to_string();
        context.last_probe_status = Some("ok".into());
        context
    }

    #[test]
    fn what_is_fetched_follows_the_kind_and_the_listed_size() {
        assert_eq!(plan("/p/a.png", Some(10)), Plan::Picture("image/png"));
        assert_eq!(plan("/p/a.SVG", None), Plan::Picture("image/svg+xml"));
        assert_eq!(
            plan("/p/huge.tif.jpg", Some(REMOTE_FILE_MAX_BYTES + 1)),
            Plan::TooLarge(REMOTE_FILE_MAX_BYTES)
        );
        assert_eq!(
            plan("/p/exact.jpg", Some(REMOTE_FILE_MAX_BYTES)),
            Plan::Picture("image/jpeg")
        );
        for text in [
            "/p/a.csv",
            "/p/a.tsv",
            "/p/notes.md",
            "/p/run.py",
            "/p/README",
            "/p/x.toml",
        ] {
            assert_eq!(plan(text, Some(u64::MAX)), Plan::Head, "{text}");
        }
        for (path, expected) in [
            ("/p/paper.PDF", Plan::Pdf),
            ("/p/t.docx", Plan::Document),
            ("/p/s.xlsx", Plan::Document),
        ] {
            assert_eq!(plan(path, Some(10)), expected, "{path}");
            assert_eq!(
                plan(path, Some(REMOTE_FILE_MAX_BYTES + 1)),
                Plan::TooLarge(REMOTE_FILE_MAX_BYTES)
            );
        }
        assert_eq!(plan("/p/data.zip", None), Plan::NotShown);
    }

    #[test]
    fn html_document_preview_fetches_full_pages_with_fake_ssh_and_rejects_large_or_invalid_files() {
        assert_eq!(
            REMOTE_FILE_MAX_BYTES,
            wisp_dto::native_files::HTML_PREVIEW_MAX_BYTES
        );
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let source = format!("<p>{}</p>", "x".repeat(TEXT_HEAD as usize + 1));
        let mut reply = b"WISP_REMOTE_FILE_V1\0".to_vec();
        reply.extend_from_slice(source.as_bytes());
        for path in [
            "/data/report.HTML",
            "/data/report.htm",
            "/data/report.xhtml",
        ] {
            assert_eq!(plan(path, None), Plan::Html);
            let mut runner = answering(&reply);
            let file = fetch("gpu", &context, path, None, &mut runner).unwrap();
            assert_eq!(
                file.body,
                RemoteFileBody::Text {
                    text: source.clone(),
                    truncated: false
                }
            );
            assert_eq!(
                runner.asked[0].args.last().unwrap(),
                &remote_file_script(path, REMOTE_FILE_MAX_BYTES).unwrap()
            );
        }
        let mut idle = Answers {
            outputs: vec![],
            asked: vec![],
        };
        assert!(matches!(
            fetch(
                "gpu",
                &context,
                "/data/large.html",
                Some(REMOTE_FILE_MAX_BYTES + 1),
                &mut idle
            )
            .unwrap()
            .body,
            RemoteFileBody::TooLarge { .. }
        ));
        assert!(idle.asked.is_empty());
        let mut invalid = answering(b"WISP_REMOTE_FILE_V1\0\xff");
        assert!(fetch("gpu", &context, "/data/bad.html", None, &mut invalid)
            .unwrap_err()
            .contains("UTF-8"));
    }

    #[cfg(feature = "svg")]
    #[test]
    fn workbook_preview_fetches_typed_sheets_without_real_ssh() {
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let bytes = workbook_fixture::basic();
        let mut reply = b"WISP_REMOTE_FILE_V1\0".to_vec();
        reply.extend_from_slice(&bytes);
        for path in ["/data/结果.xlsx", "/data/results.XLSM"] {
            let mut runner = answering(&reply);
            let file = fetch("gpu", &context, path, None, &mut runner).unwrap();
            let RemoteFileBody::Workbook(book) = file.body else {
                panic!("expected workbook")
            };
            assert_eq!(book.sheets.len(), 2);
            assert_eq!(book.sheets[0].cell(0, 2).unwrap().text, "5");
            assert_eq!(file.size, Some(bytes.len() as u64));
            assert_eq!(
                runner.asked[0].args.last().unwrap(),
                &remote_file_script(path, REMOTE_FILE_MAX_BYTES).unwrap()
            );
        }
        let mut idle = Answers {
            outputs: vec![],
            asked: vec![],
        };
        assert!(matches!(
            fetch(
                "gpu",
                &context,
                "/data/large.xlsx",
                Some(REMOTE_FILE_MAX_BYTES + 1),
                &mut idle
            )
            .unwrap()
            .body,
            RemoteFileBody::TooLarge { .. }
        ));
        assert!(idle.asked.is_empty());
        let mut invalid = answering(b"WISP_REMOTE_FILE_V1\0not a workbook");
        assert!(fetch("gpu", &context, "/data/bad.xlsx", None, &mut invalid).is_err());
    }

    #[cfg(feature = "svg")]
    #[test]
    fn workbook_formats_remote_preview_retains_saved_number_display() {
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let mut reply = b"WISP_REMOTE_FILE_V1\0".to_vec();
        reply.extend_from_slice(&workbook_fixture::formatted());
        let mut runner = answering(&reply);
        let file = fetch("gpu", &context, "/data/formatted.xlsx", None, &mut runner).unwrap();
        let RemoteFileBody::Workbook(book) = file.body else {
            panic!("expected workbook")
        };
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "12.50%");
        assert_eq!(book.sheets[0].cell(0, 3).unwrap().text, "60:00:00");
        assert_eq!(
            book.sheets[0].cell(1, 0).unwrap().formula.as_deref(),
            Some("A1*2")
        );
        assert_eq!(runner.asked.len(), 1);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn office_images_remote_preview_uses_only_the_opened_file_bytes() {
        use wisp_dto::notebook_preview::Part;
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        for (path, bytes) in [
            ("/data/paper.DOCX", office_fixture::docx()),
            ("/data/talk.pptx", office_fixture::pptx()),
            ("/data/paper.odt", office_fixture::odf(false)),
            ("/data/talk.odp", office_fixture::odf(true)),
            ("/data/paper.rtf", office_fixture::rtf()),
            ("/data/paper.epub", office_fixture::epub()),
        ] {
            let mut reply = b"WISP_REMOTE_FILE_V1\0".to_vec();
            reply.extend_from_slice(&bytes);
            let mut runner = answering(&reply);
            let file = fetch("gpu", &context, path, None, &mut runner).unwrap();
            let RemoteFileBody::RichDocument(parts) = file.body else {
                panic!("expected rich document");
            };
            assert!(
                parts
                    .iter()
                    .any(|part| matches!(part,Part::Html{images,..} if images.len()==1)),
                "{path}"
            );
            assert_eq!(
                runner.asked.len(),
                1,
                "embedded figures must not open a second SSH resource"
            );
            assert_eq!(
                runner.asked[0].args.last().unwrap(),
                &remote_file_script(path, REMOTE_FILE_MAX_BYTES).unwrap()
            );
            let mut idle = Answers {
                outputs: vec![],
                asked: vec![],
            };
            assert!(matches!(
                fetch(
                    "gpu",
                    &context,
                    path,
                    Some(REMOTE_FILE_MAX_BYTES + 1),
                    &mut idle
                )
                .unwrap()
                .body,
                RemoteFileBody::TooLarge { .. }
            ));
            assert!(idle.asked.is_empty());
        }
        let mut broken = answering(b"WISP_REMOTE_FILE_V1\0bad document");
        assert!(fetch("gpu", &context, "/data/bad.docx", None, &mut broken).is_err());
    }

    #[cfg(feature = "svg")]
    #[test]
    fn workbook_binary_preview_fetches_typed_data_without_real_ssh() {
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        for (path, bytes) in [
            (
                "/data/结果.XLS",
                include_bytes!("../../../contracts/workbook-preview/v1/binary.xls").as_slice(),
            ),
            (
                "/data/结果.XLSB",
                include_bytes!("../../../contracts/workbook-preview/v1/binary.xlsb").as_slice(),
            ),
        ] {
            let mut reply = b"WISP_REMOTE_FILE_V1\0".to_vec();
            reply.extend_from_slice(bytes);
            let mut runner = answering(&reply);
            let file = fetch("gpu", &context, path, None, &mut runner).unwrap();
            let RemoteFileBody::Workbook(book) = file.body else {
                panic!("expected native workbook");
            };
            assert_eq!(book.sheets[0].name, "结果");
            assert_eq!(
                book.sheets[0].cell(3, 3).unwrap().formula.as_deref(),
                Some("B4+1")
            );
            assert_eq!(book.sheets[0].cell(4, 1).unwrap().text, "12.5%");
            assert_eq!(runner.asked.len(), 1);
            assert_eq!(
                runner.asked[0].args.last().unwrap(),
                &remote_file_script(path, REMOTE_FILE_MAX_BYTES).unwrap()
            );
            let mut idle = Answers {
                outputs: vec![],
                asked: vec![],
            };
            assert!(matches!(
                fetch(
                    "gpu",
                    &context,
                    path,
                    Some(REMOTE_FILE_MAX_BYTES + 1),
                    &mut idle
                )
                .unwrap()
                .body,
                RemoteFileBody::TooLarge { .. }
            ));
            assert!(idle.asked.is_empty());
            let mut broken = answering(b"WISP_REMOTE_FILE_V1\0bad workbook");
            assert!(fetch("gpu", &context, path, None, &mut broken).is_err());
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn workbook_ods_preview_fetches_typed_sheets_without_real_ssh() {
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let mut reply = b"WISP_REMOTE_FILE_V1\0".to_vec();
        reply.extend_from_slice(&ods_fixture::basic());
        let mut runner = answering(&reply);
        let file = fetch("gpu", &context, "/data/分析.ODS", None, &mut runner).unwrap();
        let RemoteFileBody::Workbook(book) = file.body else {
            panic!("expected workbook")
        };
        assert_eq!(book.sheets.len(), 2);
        assert_eq!(book.sheets[0].cell(0, 3).unwrap().text, "5.00");
        assert_eq!(
            book.sheets[0].cell(0, 3).unwrap().formula.as_deref(),
            Some("of:=SUM([.B1:.C1])")
        );
        assert_eq!(runner.asked.len(), 1);
        assert_eq!(
            runner.asked[0].args.last().unwrap(),
            &remote_file_script("/data/分析.ODS", REMOTE_FILE_MAX_BYTES).unwrap()
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn workbook_ods_styles_remote_preview_uses_only_the_opened_archive() {
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let mut reply = b"WISP_REMOTE_FILE_V1\0".to_vec();
        reply.extend_from_slice(&ods_fixture::formatted());
        let mut runner = answering(&reply);
        let file = fetch("gpu", &context, "/data/formats.ods", None, &mut runner).unwrap();
        let RemoteFileBody::Workbook(book) = file.body else {
            panic!("expected workbook")
        };
        assert_eq!(book.sheets[0].cell(0, 0).unwrap().text, "12.50%");
        assert_eq!(book.sheets[0].cell(0, 4).unwrap().text, "36:30:00");
        assert_eq!(book.sheets[0].cell(0, 7).unwrap().text, "(2.50)");
        assert_eq!(
            book.sheets[0].cell(1, 0).unwrap().formula.as_deref(),
            Some("of:=[.A1]*2")
        );
        assert_eq!(runner.asked.len(), 1);
    }

    #[test]
    fn notebook_preview_fetches_a_whole_bounded_file_without_real_ssh() {
        assert_eq!(
            REMOTE_FILE_MAX_BYTES,
            wisp_dto::notebook_preview::MAX_SOURCE_BYTES
        );
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let path = "/data/QC.IPYNB";
        assert_eq!(plan(path, None), Plan::Notebook);
        let source=serde_json::json!({"cells":[{"cell_type":"markdown","source":"x".repeat(TEXT_HEAD as usize+1)}]}).to_string();
        let mut bytes = b"WISP_REMOTE_FILE_V1\0".to_vec();
        bytes.extend_from_slice(source.as_bytes());
        let mut runner = answering(&bytes);
        let file = fetch("gpu", &context, path, Some(1), &mut runner).unwrap();
        assert_eq!(
            file.body,
            RemoteFileBody::Text {
                text: source.clone(),
                truncated: false
            }
        );
        assert_eq!(file.size, Some(source.len() as u64));
        assert_eq!(
            runner.asked[0].args.last().unwrap(),
            &remote_file_script(path, REMOTE_FILE_MAX_BYTES).unwrap()
        );
        let mut idle = Answers {
            outputs: vec![],
            asked: vec![],
        };
        assert!(matches!(
            fetch(
                "gpu",
                &context,
                path,
                Some(REMOTE_FILE_MAX_BYTES + 1),
                &mut idle
            )
            .unwrap()
            .body,
            RemoteFileBody::TooLarge { .. }
        ));
        assert!(idle.asked.is_empty());
        let mut invalid = answering(b"WISP_REMOTE_FILE_V1\0\xff");
        assert!(fetch("gpu", &context, path, None, &mut invalid)
            .unwrap_err()
            .contains("UTF-8"));
    }

    #[test]
    fn text_is_its_first_megabyte_and_says_when_it_was_cut() {
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let path = "/data/it's; $(rm -rf ~) -x.csv";
        let mut runner = answering(b"motd\nWISP_REMOTE_FILE_TEXT_V1\x005000000\0gene,n\nA,1\n");
        let file = fetch("gpu", &context, path, Some(5_000_000), &mut runner).unwrap();
        assert_eq!(file.size, Some(5_000_000));
        assert_eq!(
            file.body,
            RemoteFileBody::Text {
                text: "gene,n\nA,1\n".into(),
                truncated: true
            }
        );
        // One ssh, whose remote command is the shared head script with the
        // name quoted as data.
        assert_eq!(runner.asked.len(), 1);
        let asked = &runner.asked[0];
        assert_eq!(asked.program, "ssh");
        assert_eq!(
            asked.args.last().unwrap(),
            &remote_text_file_script(path, TEXT_HEAD).unwrap()
        );
        assert!(asked
            .args
            .last()
            .unwrap()
            .contains("f='/data/it'\"'\"'s; $(rm -rf ~) -x.csv'\n"));
        // A whole short file is not cut.
        let mut whole = answering(b"WISP_REMOTE_FILE_TEXT_V1\x003\0hi\n");
        let file = fetch("gpu", &context, "~/a.txt", Some(3), &mut whole).unwrap();
        assert!(matches!(
            file.body,
            RemoteFileBody::Text {
                truncated: false,
                ..
            }
        ));
        // An unnamed kind whose head is not UTF-8 is not shown.
        let mut binary = answering(b"WISP_REMOTE_FILE_TEXT_V1\x004\0\0\x01\x02\x03");
        let file = fetch("gpu", &context, "/data/reads.bam", None, &mut binary).unwrap();
        assert_eq!(file.body, RemoteFileBody::NotShown);
        assert_eq!(file.size, Some(4));
    }

    #[test]
    fn a_picture_comes_whole_and_one_too_large_is_never_fetched() {
        let dir = tempfile::tempdir().unwrap();
        let context = host(&dir);
        let png = b"\x89PNG\r\n\x1a\n\0\xff";
        let mut stdout = b"WISP_REMOTE_FILE_V1\0".to_vec();
        stdout.extend_from_slice(png);
        let mut runner = answering(&stdout);
        let file = fetch("gpu", &context, "/fig/a b.png", Some(10), &mut runner).unwrap();
        assert_eq!(
            file.body,
            RemoteFileBody::Picture {
                content_type: "image/png".into(),
                bytes: png.to_vec()
            }
        );
        assert_eq!(
            runner.asked[0].args.last().unwrap(),
            &remote_file_script("/fig/a b.png", REMOTE_FILE_MAX_BYTES).unwrap()
        );
        // Over the cap by the listing: nothing is asked.
        let mut idle = Answers {
            outputs: Vec::new(),
            asked: Vec::new(),
        };
        let file = fetch(
            "gpu",
            &context,
            "/fig/big.png",
            Some(REMOTE_FILE_MAX_BYTES + 1),
            &mut idle,
        )
        .unwrap();
        assert_eq!(
            file.body,
            RemoteFileBody::TooLarge {
                limit: REMOTE_FILE_MAX_BYTES
            }
        );
        // Nor for a kind that is never shown.
        let file = fetch("gpu", &context, "/p/data.zip", Some(9), &mut idle).unwrap();
        assert_eq!(file.body, RemoteFileBody::NotShown);
        assert!(idle.asked.is_empty());
        let mut pdf = answering(b"WISP_REMOTE_FILE_V1\0%PDF-1.4");
        let result = fetch("gpu", &context, "/p/paper.pdf", None, &mut pdf).unwrap();
        assert_eq!(result.body, RemoteFileBody::Pdf(b"%PDF-1.4".to_vec()));
        let mut document = answering(br"WISP_REMOTE_FILE_V1");
        document.outputs[0]
            .stdout
            .extend_from_slice(b"\0{\\rtf1 Hello}");
        let result = fetch("gpu", &context, "/p/test.rtf", None, &mut document).unwrap();
        #[cfg(not(feature = "svg"))]
        assert!(
            matches!(result.body, RemoteFileBody::Document(ref text) if text.contains("Hello"))
        );
        #[cfg(feature = "svg")]
        assert!(
            matches!(result.body, RemoteFileBody::RichDocument(ref parts)
            if parts.iter().any(|part| matches!(part, wisp_dto::notebook_preview::Part::Html{text,..} if text.contains("Hello"))))
        );
        // The host refusing it (it grew since the listing) is an error.
        let mut refused = Answers {
            outputs: vec![RemoteOutput {
                status: 67,
                stdout: Vec::new(),
                stderr: "Remote file exceeds 33554432 byte limit: /fig/a.png".into(),
            }],
            asked: Vec::new(),
        };
        assert!(fetch("gpu", &context, "/fig/a.png", Some(1), &mut refused)
            .unwrap_err()
            .contains("byte limit"));
        // A path with a line break never reaches the host.
        let mut idle = Answers {
            outputs: Vec::new(),
            asked: Vec::new(),
        };
        assert!(fetch("gpu", &context, "/a\nrm -rf /.txt", None, &mut idle).is_err());
        assert!(idle.asked.is_empty());
    }
}
