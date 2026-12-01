//! The skills bundled in the binary, served through the `--skill` flags of the Skillflag convention.

use anyhow::{Context, Result, bail};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::io::Write;

/// The Skillflag version these flags follow.
const SKILLFLAG_VERSION: &str = "0.1";

/// The skill `--skill` prints when no request follows it.
const GUIDE: &str = "gh-arriba";

/// The size of a tar block.
const BLOCK: usize = 512;

/// A bundled skill, which is a directory that holds one SKILL.md.
pub struct Skill {
    pub id: &'static str,
    pub text: &'static str,
}

/// Every bundled skill, in ID order.
pub const SKILLS: &[Skill] = &[
    Skill {
        id: "dependabot-merge",
        text: include_str!("../skills/dependabot-merge/SKILL.md"),
    },
    Skill {
        id: "dependabot-triage",
        text: include_str!("../skills/dependabot-triage/SKILL.md"),
    },
    Skill {
        id: "gh-arriba",
        text: include_str!("../skills/gh-arriba/SKILL.md"),
    },
];

/// The frontmatter field a listing shows.
#[derive(Deserialize)]
struct Meta {
    description: String,
}

/// The JSON document `--skill list --json` prints.
#[derive(Serialize)]
struct Listing {
    skillflag_version: &'static str,
    skills: Vec<Entry>,
}

#[derive(Serialize)]
struct Entry {
    id: &'static str,
    summary: String,
    version: &'static str,
    files: usize,
    digest: String,
}

impl Skill {
    /// The YAML between the `---` lines that open SKILL.md.
    fn frontmatter(&self) -> Result<&'static str> {
        self.text
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .map(|(yaml, _)| yaml)
            .with_context(|| format!("Skill {} has no frontmatter", self.id))
    }

    /// The description on one line, as a listing shows it.
    fn summary(&self) -> Result<String> {
        let meta: Meta = serde_yaml::from_str(self.frontmatter()?)
            .with_context(|| format!("Skill {} has malformed frontmatter", self.id))?;
        Ok(meta
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "))
    }

    /// The skill's directory as a tar stream, in the byte layout Skillflag's own exporters write.
    fn tar(&self) -> Vec<u8> {
        let dir = format!("{}/", self.id);
        let mut out = Vec::new();
        out.extend(header(&dir, 0o755, 0, b'5'));
        out.extend(header(
            &format!("{dir}SKILL.md"),
            0o644,
            self.text.len(),
            b'0',
        ));
        out.extend(self.text.as_bytes());
        // Data is padded to a whole block, and two empty blocks end the stream.
        out.resize(out.len().next_multiple_of(BLOCK) + 2 * BLOCK, 0);
        out
    }

    /// The digest of the tar stream, which an installer checks the export against.
    fn digest(&self) -> String {
        sha256(&self.tar())
    }
}

/// A SHA-256 as `sha256:` and lowercase hex.
fn sha256(bytes: &[u8]) -> String {
    let hex: String = digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// Write `text` at the start of `field`.
fn put(field: &mut [u8], text: &str) {
    field[..text.len()].copy_from_slice(text.as_bytes());
}

/// A ustar header for a directory or a file. Each numeric field ends in a space, as Skillflag's
/// deterministic tar contract lays it out, so the stream and its digest match other exporters'.
fn header(name: &str, mode: u32, size: usize, kind: u8) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    put(&mut block[..100], name);
    put(&mut block[100..108], &format!("{mode:06o} \0"));
    // The owner is root and the time is the epoch, so the same skill always gives the same bytes.
    put(&mut block[108..116], "000000 \0");
    put(&mut block[116..124], "000000 \0");
    put(&mut block[124..136], &format!("{size:011o} "));
    put(&mut block[136..148], "00000000000 ");
    block[156] = kind;
    put(&mut block[257..265], "ustar\x0000");
    put(&mut block[329..337], "000000 \0");
    put(&mut block[337..345], "000000 \0");
    // The checksum counts its own field as spaces.
    block[148..156].fill(b' ');
    let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
    put(&mut block[148..156], &format!("{sum:06o} \0"));
    block
}

fn find(id: &str) -> Result<&'static Skill> {
    SKILLS
        .iter()
        .find(|skill| skill.id == id)
        .with_context(|| format!("No skill named {id}. Run `gh arriba --skill list` for the IDs."))
}

fn listing() -> Result<Listing> {
    let mut skills = Vec::new();
    for skill in SKILLS {
        skills.push(Entry {
            id: skill.id,
            summary: skill.summary()?,
            version: env!("CARGO_PKG_VERSION"),
            files: 1,
            digest: skill.digest(),
        });
    }
    Ok(Listing {
        skillflag_version: SKILLFLAG_VERSION,
        skills,
    })
}

/// The bytes that answer the words after `--skill`.
pub fn render(request: &[String], json: bool) -> Result<Vec<u8>> {
    let words: Vec<&str> = request.iter().map(String::as_str).collect();
    Ok(match words.as_slice() {
        [] => find(GUIDE)?.text.into(),
        ["list"] if json => {
            let mut out = serde_json::to_vec_pretty(&listing()?)?;
            out.push(b'\n');
            out
        }
        ["list"] => {
            let mut out = Vec::new();
            for skill in SKILLS {
                writeln!(out, "{}\t{}", skill.id, skill.summary()?)?;
            }
            out
        }
        ["show", id] => find(id)?.text.into(),
        ["export", id] => find(id)?.tar(),
        ["show" | "export"] => bail!(
            "--skill {} needs a skill ID. Run `gh arriba --skill list` for the IDs.",
            words[0]
        ),
        _ => bail!(
            "--skill takes list, show ID, or export ID, not \"{}\"",
            words.join(" ")
        ),
    })
}

/// Print what the words after `--skill` ask for.
pub fn run(request: &[String], json: bool) -> Result<()> {
    let out = render(request, json)?;
    std::io::stdout().lock().write_all(&out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(words: &[&str], json: bool) -> Result<Vec<u8>> {
        let request: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        render(&request, json)
    }

    /// A numeric header field, which is octal digits ended by a space.
    fn octal(field: &[u8]) -> usize {
        let digits = std::str::from_utf8(field).unwrap();
        usize::from_str_radix(digits.trim_end_matches(['\0', ' ']), 8).unwrap()
    }

    #[test]
    fn every_skill_has_the_frontmatter_the_format_requires() {
        for skill in SKILLS {
            let meta: serde_yaml::Value = serde_yaml::from_str(skill.frontmatter().unwrap())
                .unwrap_or_else(|e| panic!("{}: {e}", skill.id));
            // The Agent Skills format names a skill after its directory.
            assert_eq!(meta["name"].as_str(), Some(skill.id));
            let description = meta["description"].as_str().unwrap_or_default();
            assert!(
                (1..=1024).contains(&description.len()),
                "{}: description of {} bytes",
                skill.id,
                description.len()
            );
            assert!(
                skill
                    .id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{}",
                skill.id
            );
            // A checkout that rewrote line endings would change the bytes and so the digest.
            assert!(!skill.text.contains('\r'), "{} has a CR", skill.id);
        }
        assert!(SKILLS.is_sorted_by_key(|skill| skill.id));
    }

    #[test]
    fn bare_skill_and_show_print_a_skill_whole() {
        let guide = find(GUIDE).unwrap().text.as_bytes();
        assert!(guide.starts_with(b"---\nname: gh-arriba\n"));
        assert_eq!(ask(&[], false).unwrap(), guide);
        assert_eq!(ask(&["show", GUIDE], false).unwrap(), guide);
    }

    #[test]
    fn list_prints_an_id_and_a_summary_per_line() {
        let out = String::from_utf8(ask(&["list"], false).unwrap()).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), SKILLS.len());
        for (line, skill) in lines.iter().zip(SKILLS) {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 2, "{line}");
            assert_eq!(fields[0], skill.id);
            assert!(!fields[1].is_empty());
        }
    }

    #[test]
    fn the_json_listing_carries_the_digest_of_each_export() {
        let out = ask(&["list"], true).unwrap();
        let listing: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(listing["skillflag_version"], "0.1");
        let skills = listing["skills"].as_array().unwrap();
        assert_eq!(skills.len(), SKILLS.len());
        for (entry, skill) in skills.iter().zip(SKILLS) {
            assert_eq!(entry["id"], skill.id);
            assert_eq!(entry["version"], env!("CARGO_PKG_VERSION"));
            assert_eq!(entry["files"], 1);
            let tar = ask(&["export", skill.id], false).unwrap();
            assert_eq!(entry["digest"], sha256(&tar));
        }
    }

    #[test]
    fn a_digest_is_prefixed_lowercase_hex() {
        assert_eq!(
            sha256(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn an_export_is_a_tar_of_the_skill_directory() {
        for skill in SKILLS {
            let tar = ask(&["export", skill.id], false).unwrap();
            let size = skill.text.len();
            assert_eq!(
                tar.len(),
                2 * BLOCK + size.next_multiple_of(BLOCK) + 2 * BLOCK
            );

            let (dir, rest) = tar.split_at(BLOCK);
            let name = format!("{}/", skill.id);
            assert!(dir.starts_with(name.as_bytes()));
            assert_eq!(dir[name.len()], 0);
            assert_eq!(&dir[100..108], b"000755 \0");
            assert_eq!(octal(&dir[124..136]), 0);
            assert_eq!(dir[156], b'5');

            let (file, rest) = rest.split_at(BLOCK);
            let name = format!("{}/SKILL.md", skill.id);
            assert!(file.starts_with(name.as_bytes()));
            assert_eq!(file[name.len()], 0);
            assert_eq!(&file[100..108], b"000644 \0");
            assert_eq!(octal(&file[124..136]), size);
            assert_eq!(file[156], b'0');

            for block in [dir, file] {
                // The owner and the group are both root.
                assert_eq!(&block[108..116], b"000000 \0");
                assert_eq!(&block[116..124], b"000000 \0");
                assert_eq!(&block[136..148], b"00000000000 ");
                assert_eq!(&block[257..265], b"ustar\x0000");
                // The stored checksum is the sum of the header with that field as spaces.
                let sum: usize = block[..148]
                    .iter()
                    .chain(&[b' '; 8])
                    .chain(&block[156..])
                    .map(|&byte| usize::from(byte))
                    .sum();
                assert_eq!(octal(&block[148..156]), sum);
                assert_eq!(&block[154..156], b" \0");
            }

            assert_eq!(&rest[..size], skill.text.as_bytes());
            assert!(rest[size..].iter().all(|&byte| byte == 0));
        }
    }

    #[test]
    fn an_unknown_request_or_skill_is_an_error() {
        let unknown = ask(&["show", "nope"], false).unwrap_err().to_string();
        assert!(unknown.contains("No skill named nope"), "{unknown}");
        assert!(ask(&["export", "nope"], false).is_err());
        let missing = ask(&["export"], false).unwrap_err().to_string();
        assert!(missing.contains("needs a skill ID"), "{missing}");
        let request = ask(&["install"], false).unwrap_err().to_string();
        assert!(request.contains("not \"install\""), "{request}");
        assert!(ask(&["list", "extra"], false).is_err());
    }
}
