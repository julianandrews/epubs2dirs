use std::fs::File;
use std::io::Write;
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Clone, Copy)]
pub enum EpubVersion {
    Epub2,
    Epub3,
}

pub struct Creator<'a> {
    pub name: &'a str,
    pub file_as: Option<&'a str>,
    pub role: Option<&'a str>,
}

impl<'a> Creator<'a> {
    pub fn author(name: &'a str, file_as: Option<&'a str>) -> Self {
        Self {
            name,
            file_as,
            role: Some("aut"),
        }
    }
}

pub fn write_epub(path: &Path, version: EpubVersion, creators: &[Creator<'_>], subjects: &[&str]) {
    write_epub_with_contributors(path, version, creators, &[], subjects);
}

pub fn write_epub_with_contributors(
    path: &Path,
    version: EpubVersion,
    creators: &[Creator<'_>],
    contributors: &[Creator<'_>],
    subjects: &[&str],
) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);

    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("mimetype", stored).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();

    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("META-INF/container.xml", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#,
    )
    .unwrap();

    zip.start_file("OEBPS/content.opf", deflated).unwrap();
    zip.write_all(opf(version, creators, contributors, subjects).as_bytes())
        .unwrap();

    zip.start_file("OEBPS/nav.xhtml", deflated).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Test</title></head>
<body><nav><ol><li><a href="nav.xhtml">Test</a></li></ol></nav></body>
</html>
"#,
    )
    .unwrap();

    zip.finish().unwrap();
}

fn opf(
    version: EpubVersion,
    creators: &[Creator<'_>],
    contributors: &[Creator<'_>],
    subjects: &[&str],
) -> String {
    let (package_version, metadata_attrs) = match version {
        EpubVersion::Epub2 => ("2.0", " xmlns:opf=\"http://www.idpf.org/2007/opf\""),
        EpubVersion::Epub3 => ("3.0", ""),
    };

    let mut metadata = String::new();
    metadata.push_str("    <dc:identifier id=\"uid\">test-id</dc:identifier>\n");
    metadata.push_str("    <dc:title>Test Book</dc:title>\n");
    metadata.push_str("    <dc:language>en</dc:language>\n");
    for subject in subjects {
        metadata.push_str(&format!(
            "    <dc:subject>{}</dc:subject>\n",
            xml_escape(subject)
        ));
    }

    for (index, creator) in creators.iter().enumerate() {
        contributor_metadata(
            &mut metadata,
            version,
            "dc:creator",
            "creator",
            index,
            creator,
        );
    }
    for (index, contributor) in contributors.iter().enumerate() {
        contributor_metadata(
            &mut metadata,
            version,
            "dc:contributor",
            "contributor",
            index,
            contributor,
        );
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"{package_version}\" unique-identifier=\"uid\">
  <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"{metadata_attrs}>
{metadata}  </metadata>
  <manifest>
    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>
  </manifest>
  <spine>
    <itemref idref=\"nav\"/>
  </spine>
</package>
"
    )
}

fn contributor_metadata(
    metadata: &mut String,
    version: EpubVersion,
    tag: &str,
    id_prefix: &str,
    index: usize,
    contributor: &Creator<'_>,
) {
    let name = xml_escape(contributor.name);
    let id = format!("{id_prefix}{index}");
    match version {
        EpubVersion::Epub2 => {
            let mut attrs = String::new();
            if let Some(file_as) = contributor.file_as {
                attrs.push_str(&format!(" opf:file-as=\"{}\"", xml_escape(file_as)));
            }
            if let Some(role) = contributor.role {
                attrs.push_str(&format!(" opf:role=\"{}\"", xml_escape(role)));
            }
            metadata.push_str(&format!("    <{tag}{attrs}>{name}</{tag}>\n"));
        }
        EpubVersion::Epub3 => {
            metadata.push_str(&format!("    <{tag} id=\"{id}\">{name}</{tag}>\n"));
            if let Some(file_as) = contributor.file_as {
                metadata.push_str(&format!(
                    "    <meta refines=\"#{id}\" property=\"file-as\">{}</meta>\n",
                    xml_escape(file_as)
                ));
            }
            if let Some(role) = contributor.role {
                metadata.push_str(&format!(
                    "    <meta refines=\"#{id}\" property=\"role\" scheme=\"marc:relators\">{}</meta>\n",
                    xml_escape(role)
                ));
            }
        }
    }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
