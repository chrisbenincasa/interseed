//! Ordered pattern-based auto-queue rule engine and file exclusion filter (ADR-0004).

use std::path::PathBuf;

use globset::{Glob, GlobMatcher, GlobSet, GlobSetBuilder};
use interseed_core::{QueueRuleActionKind, QueueRuleRecord, TransferError, TransferResult};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{DiscoveredItem, RemoteFileSpec};

/// Action applied when a [`QueueRule`] matches a [`DiscoveredItem`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuleAction {
    /// Automatically enqueue the item for download.
    AutoQueue {
        #[serde(default)]
        priority: i32,
        #[serde(default)]
        destination_override: Option<PathBuf>,
        #[serde(default)]
        auto_extract: Option<bool>,
    },
    /// Mark the item as ignored (still visible in UI for manual override).
    Ignore,
    /// Surface the item as discovered without queuing automatically.
    Manual,
}

impl RuleAction {
    /// Returns the corresponding [`QueueRuleActionKind`] stored in SQLite.
    pub fn kind(&self) -> QueueRuleActionKind {
        match self {
            Self::AutoQueue { .. } => QueueRuleActionKind::AutoQueue,
            Self::Ignore => QueueRuleActionKind::Ignore,
            Self::Manual => QueueRuleActionKind::Manual,
        }
    }
}

/// AND-combined match criteria within a single [`QueueRule`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleMatcher {
    /// Glob matched against [`DiscoveredItem::name`].
    #[serde(default)]
    pub name_glob: Option<String>,
    /// Regex matched against [`DiscoveredItem::name`].
    #[serde(default)]
    pub name_regex: Option<String>,
    /// Glob matched against [`DiscoveredItem::remote_root`].
    #[serde(default)]
    pub path_glob: Option<String>,
    /// Regex matched against [`DiscoveredItem::remote_root`].
    #[serde(default)]
    pub path_regex: Option<String>,
    /// Glob matched against `item.metadata.category` (fails to match if category is `None`).
    #[serde(default)]
    pub source_category: Option<String>,
    /// All listed tags must be present in `item.metadata.tags`.
    #[serde(default)]
    pub required_tags: Vec<String>,
    /// None of the listed tags may be present in `item.metadata.tags`.
    #[serde(default)]
    pub excluded_tags: Vec<String>,
    /// Minimum inclusive item `total_size` in bytes.
    #[serde(default)]
    pub min_size: Option<u64>,
    /// Maximum inclusive item `total_size` in bytes.
    #[serde(default)]
    pub max_size: Option<u64>,
}

fn default_true() -> bool {
    true
}

/// A single ordered rule evaluated by [`QueueRuleEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRule {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub matcher: RuleMatcher,
    pub action: RuleAction,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl QueueRule {
    /// Construct a [`QueueRule`] from a persisted [`QueueRuleRecord`].
    pub fn from_record(record: &QueueRuleRecord) -> TransferResult<Self> {
        let matcher: RuleMatcher = serde_json::from_str(&record.matchers_json).map_err(|err| {
            TransferError::Protocol(format!(
                "invalid matchers_json for queue rule '{}' ({}): {err}",
                record.name, record.id
            ))
        })?;
        let action = match record.action {
            QueueRuleActionKind::AutoQueue => RuleAction::AutoQueue {
                priority: record.priority,
                destination_override: record.destination_override.clone(),
                auto_extract: record.auto_extract,
            },
            QueueRuleActionKind::Ignore => RuleAction::Ignore,
            QueueRuleActionKind::Manual => RuleAction::Manual,
        };
        Ok(Self {
            id: record.id.clone(),
            name: record.name.clone(),
            matcher,
            action,
            enabled: record.enabled,
        })
    }
}

/// Result of evaluating a [`DiscoveredItem`] against a [`QueueRuleEngine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleEvaluation {
    pub external_id: String,
    pub item_name: String,
    pub matched_rule_id: Option<String>,
    pub matched_rule_name: Option<String>,
    pub used_default: bool,
    pub action: RuleAction,
}

struct CompiledRule {
    id: String,
    name: String,
    action: RuleAction,
    name_glob: Option<GlobMatcher>,
    name_regex: Option<Regex>,
    path_glob: Option<GlobMatcher>,
    path_regex: Option<Regex>,
    source_category: Option<GlobMatcher>,
    required_tags: Vec<String>,
    excluded_tags: Vec<String>,
    min_size: Option<u64>,
    max_size: Option<u64>,
}

impl CompiledRule {
    fn compile(rule: QueueRule) -> TransferResult<Self> {
        let m = rule.matcher;
        let compile_glob = |label: &str, pat: Option<String>| -> TransferResult<Option<GlobMatcher>> {
            pat.map(|p| {
                Glob::new(&p).map(|g| g.compile_matcher()).map_err(|err| {
                    TransferError::Protocol(format!(
                        "invalid {label} glob '{p}' in rule '{}' ({}): {err}",
                        rule.name, rule.id
                    ))
                })
            })
            .transpose()
        };
        let compile_regex = |label: &str, pat: Option<String>| -> TransferResult<Option<Regex>> {
            pat.map(|p| {
                Regex::new(&p).map_err(|err| {
                    TransferError::Protocol(format!(
                        "invalid {label} regex '{p}' in rule '{}' ({}): {err}",
                        rule.name, rule.id
                    ))
                })
            })
            .transpose()
        };

        let name_glob = compile_glob("name_glob", m.name_glob)?;
        let name_regex = compile_regex("name_regex", m.name_regex)?;
        let path_glob = compile_glob("path_glob", m.path_glob)?;
        let path_regex = compile_regex("path_regex", m.path_regex)?;
        let source_category = compile_glob("source_category", m.source_category)?;

        Ok(Self {
            id: rule.id,
            name: rule.name,
            action: rule.action,
            name_glob,
            name_regex,
            path_glob,
            path_regex,
            source_category,
            required_tags: m.required_tags,
            excluded_tags: m.excluded_tags,
            min_size: m.min_size,
            max_size: m.max_size,
        })
    }

    fn matches(&self, item: &DiscoveredItem) -> bool {
        if let Some(ref glob) = self.name_glob
            && !glob.is_match(&item.name)
        {
            return false;
        }
        if let Some(ref re) = self.name_regex
            && !re.is_match(&item.name)
        {
            return false;
        }
        if let Some(ref glob) = self.path_glob
            && !glob.is_match(&item.remote_root)
        {
            return false;
        }
        if let Some(ref re) = self.path_regex
            && !re.is_match(&item.remote_root)
        {
            return false;
        }
        if let Some(ref cat_glob) = self.source_category {
            match item.metadata.category.as_deref() {
                Some(cat) if cat_glob.is_match(cat) => {}
                _ => return false,
            }
        }
        if !self.required_tags.is_empty()
            && !self
                .required_tags
                .iter()
                .all(|req| item.metadata.tags.iter().any(|t| t == req))
        {
            return false;
        }
        if !self.excluded_tags.is_empty()
            && self
                .excluded_tags
                .iter()
                .any(|excl| item.metadata.tags.iter().any(|t| t == excl))
        {
            return false;
        }
        if let Some(min) = self.min_size
            && item.total_size < min
        {
            return false;
        }
        if let Some(max) = self.max_size
            && item.total_size > max
        {
            return false;
        }
        true
    }
}

/// Ordered, top-to-bottom, first-match-wins auto-queue rule engine.
pub struct QueueRuleEngine {
    rules: Vec<CompiledRule>,
    default_action: RuleAction,
}

impl QueueRuleEngine {
    /// Compile an ordered list of [`QueueRule`]s with a fallback `default_action`
    /// (typically [`RuleAction::Manual`] or [`RuleAction::AutoQueue`]).
    ///
    /// Disabled rules (`enabled == false`) are ignored.
    pub fn new(rules: Vec<QueueRule>, default_action: RuleAction) -> TransferResult<Self> {
        let mut compiled = Vec::with_capacity(rules.len());
        for rule in rules {
            if !rule.enabled {
                continue;
            }
            compiled.push(CompiledRule::compile(rule)?);
        }
        Ok(Self {
            rules: compiled,
            default_action,
        })
    }

    /// Build a [`QueueRuleEngine`] from persisted [`QueueRuleRecord`] rows (sorted by `position`).
    pub fn from_records(
        records: &[QueueRuleRecord],
        default_action: RuleAction,
    ) -> TransferResult<Self> {
        let mut sorted: Vec<&QueueRuleRecord> = records.iter().collect();
        sorted.sort_by_key(|r| r.position);
        let rules = sorted
            .into_iter()
            .map(QueueRule::from_record)
            .collect::<TransferResult<Vec<_>>>()?;
        Self::new(rules, default_action)
    }

    /// Evaluate a single [`DiscoveredItem`] against the ordered rule list.
    pub fn evaluate(&self, item: &DiscoveredItem) -> RuleEvaluation {
        for rule in &self.rules {
            if rule.matches(item) {
                return RuleEvaluation {
                    external_id: item.external_id.clone(),
                    item_name: item.name.clone(),
                    matched_rule_id: Some(rule.id.clone()),
                    matched_rule_name: Some(rule.name.clone()),
                    used_default: false,
                    action: rule.action.clone(),
                };
            }
        }
        RuleEvaluation {
            external_id: item.external_id.clone(),
            item_name: item.name.clone(),
            matched_rule_id: None,
            matched_rule_name: None,
            used_default: true,
            action: self.default_action.clone(),
        }
    }

    /// Dry-run preview evaluating a slice of [`DiscoveredItem`]s in order.
    pub fn preview(&self, items: &[DiscoveredItem]) -> Vec<RuleEvaluation> {
        items.iter().map(|item| self.evaluate(item)).collect()
    }
}

/// Per-profile compiled `GlobSet` for excluding unwanted files (e.g., `**/Sample/**`, `*.exe`, `*.url`).
#[derive(Debug, Clone)]
pub struct FileExcludeFilter {
    glob_set: GlobSet,
}

impl FileExcludeFilter {
    /// Compile a list of glob exclusion patterns.
    pub fn new<I, S>(patterns: I) -> TransferResult<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut builder = GlobSetBuilder::new();
        for pat in patterns {
            let pat_str = pat.as_ref();
            if pat_str.trim().is_empty() {
                continue;
            }
            let glob = Glob::new(pat_str).map_err(|err| {
                TransferError::Protocol(format!("invalid file exclude glob '{pat_str}': {err}"))
            })?;
            builder.add(glob);
        }
        let glob_set = builder.build().map_err(|err| {
            TransferError::Protocol(format!("failed to build file exclude GlobSet: {err}"))
        })?;
        Ok(Self { glob_set })
    }

    /// Create an empty filter that excludes nothing.
    pub fn empty() -> Self {
        Self {
            glob_set: GlobSet::empty(),
        }
    }

    /// Returns `true` if `relative_path` matches any exclusion pattern.
    pub fn is_excluded(&self, relative_path: &str) -> bool {
        let normalized = relative_path.trim_start_matches('/');
        self.glob_set.is_match(normalized)
    }

    /// Filter a slice of [`RemoteFileSpec`]s, returning only non-excluded files.
    pub fn filter_files(&self, files: &[RemoteFileSpec]) -> Vec<RemoteFileSpec> {
        files
            .iter()
            .filter(|f| !self.is_excluded(&f.relative_path))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use interseed_core::ItemMetadata;

    use super::*;

    fn sample_item(
        id: &str,
        name: &str,
        remote_root: &str,
        size: u64,
        category: Option<&str>,
        tags: &[&str],
    ) -> DiscoveredItem {
        DiscoveredItem {
            external_id: id.to_string(),
            name: name.to_string(),
            remote_root: remote_root.to_string(),
            total_size: size,
            files: vec![],
            metadata: ItemMetadata {
                category: category.map(ToOwned::to_owned),
                tags: tags.iter().map(|t| (*t).to_string()).collect(),
                tracker: None,
                remote_mtime: None,
                save_path: None,
            },
        }
    }

    #[test]
    fn first_match_wins_and_disabled_rules_are_skipped() {
        let rules = vec![
            QueueRule {
                id: "r-disabled".into(),
                name: "Disabled catch-all".into(),
                matcher: RuleMatcher::default(),
                action: RuleAction::Ignore,
                enabled: false,
            },
            QueueRule {
                id: "r-ignore-cam".into(),
                name: "Ignore CAM releases".into(),
                matcher: RuleMatcher {
                    name_regex: Some(r"(?i)\bCAM\b".into()),
                    ..Default::default()
                },
                action: RuleAction::Ignore,
                enabled: true,
            },
            QueueRule {
                id: "r-sonarr-1080p".into(),
                name: "Auto-queue Sonarr 1080p".into(),
                matcher: RuleMatcher {
                    name_glob: Some("*1080p*".into()),
                    source_category: Some("sonarr*".into()),
                    required_tags: vec!["verified".into()],
                    excluded_tags: vec!["interseed-synced".into()],
                    min_size: Some(100_000_000),
                    max_size: Some(50_000_000_000),
                    ..Default::default()
                },
                action: RuleAction::AutoQueue {
                    priority: 10,
                    destination_override: Some(PathBuf::from("/mnt/tv")),
                    auto_extract: Some(true),
                },
                enabled: true,
            },
        ];

        let engine = QueueRuleEngine::new(rules, RuleAction::Manual).unwrap();

        let items = vec![
            sample_item(
                "h1",
                "Movie.2026.1080p.CAM.mkv",
                "downloads/movies/Movie.2026.1080p.CAM.mkv",
                2_000_000_000,
                Some("sonarr"),
                &["verified"],
            ),
            sample_item(
                "h2",
                "Show.S01E01.1080p.WEB-DL.mkv",
                "downloads/tv/Show.S01E01.1080p.WEB-DL.mkv",
                1_500_000_000,
                Some("sonarr-4k"),
                &["verified", "hd"],
            ),
            sample_item(
                "h3",
                "Show.S01E02.1080p.WEB-DL.mkv",
                "downloads/tv/Show.S01E02.1080p.WEB-DL.mkv",
                1_500_000_000,
                Some("sonarr"),
                &["verified", "interseed-synced"],
            ),
            sample_item(
                "h4",
                "Random.Archive.zip",
                "downloads/misc/Random.Archive.zip",
                50_000,
                None,
                &[],
            ),
        ];

        let preview = engine.preview(&items);
        assert_eq!(preview.len(), 4);

        // h1 matched r-ignore-cam first (even though it also had 1080p + sonarr)
        assert_eq!(preview[0].matched_rule_id.as_deref(), Some("r-ignore-cam"));
        assert!(!preview[0].used_default);
        assert_eq!(preview[0].action, RuleAction::Ignore);

        // h2 matched r-sonarr-1080p
        assert_eq!(
            preview[1].matched_rule_id.as_deref(),
            Some("r-sonarr-1080p")
        );
        assert_eq!(
            preview[1].matched_rule_name.as_deref(),
            Some("Auto-queue Sonarr 1080p")
        );
        assert!(!preview[1].used_default);
        assert_eq!(
            preview[1].action,
            RuleAction::AutoQueue {
                priority: 10,
                destination_override: Some(PathBuf::from("/mnt/tv")),
                auto_extract: Some(true),
            }
        );

        // h3 excluded by `interseed-synced` tag -> falls through to default Manual
        assert_eq!(preview[2].matched_rule_id, None);
        assert!(preview[2].used_default);
        assert_eq!(preview[2].action, RuleAction::Manual);

        // h4 falls through to default Manual
        assert!(preview[3].used_default);
        assert_eq!(preview[3].action, RuleAction::Manual);
    }

    #[test]
    fn path_matchers_and_size_bounds_work() {
        let rules = vec![QueueRule {
            id: "r-tv-path".into(),
            name: "TV path small".into(),
            matcher: RuleMatcher {
                path_glob: Some("downloads/tv/*".into()),
                path_regex: Some(r"S\d{2}E\d{2}".into()),
                min_size: Some(1_000),
                max_size: Some(5_000),
                ..Default::default()
            },
            action: RuleAction::AutoQueue {
                priority: 5,
                destination_override: None,
                auto_extract: None,
            },
            enabled: true,
        }];
        let engine = QueueRuleEngine::new(
            rules,
            RuleAction::AutoQueue {
                priority: 0,
                destination_override: None,
                auto_extract: None,
            },
        )
        .unwrap();

        let in_bounds = sample_item(
            "a",
            "Ep",
            "downloads/tv/Show.S01E02",
            3_000,
            None,
            &[],
        );
        let too_large = sample_item(
            "b",
            "Ep",
            "downloads/tv/Show.S01E02",
            6_000,
            None,
            &[],
        );

        let eval_a = engine.evaluate(&in_bounds);
        assert_eq!(eval_a.matched_rule_id.as_deref(), Some("r-tv-path"));
        assert!(!eval_a.used_default);

        let eval_b = engine.evaluate(&too_large);
        assert!(eval_b.used_default);
        assert_eq!(
            eval_b.action,
            RuleAction::AutoQueue {
                priority: 0,
                destination_override: None,
                auto_extract: None,
            }
        );
    }

    #[test]
    fn invalid_glob_or_regex_returns_error() {
        let bad_regex = QueueRule {
            id: "bad".into(),
            name: "Bad Regex".into(),
            matcher: RuleMatcher {
                name_regex: Some("[unclosed".into()),
                ..Default::default()
            },
            action: RuleAction::Ignore,
            enabled: true,
        };
        assert!(QueueRuleEngine::new(vec![bad_regex], RuleAction::Manual).is_err());

        let bad_glob = QueueRule {
            id: "bad-g".into(),
            name: "Bad Glob".into(),
            matcher: RuleMatcher {
                path_glob: Some("[unclosed".into()),
                ..Default::default()
            },
            action: RuleAction::Ignore,
            enabled: true,
        };
        assert!(QueueRuleEngine::new(vec![bad_glob], RuleAction::Manual).is_err());
    }

    #[test]
    fn file_exclude_filter_excludes_matching_files() {
        let filter =
            FileExcludeFilter::new(["**/Sample/**", "*.exe", "*.url", "**/Thumbs.db"]).unwrap();

        assert!(filter.is_excluded("Sample/clip.mkv"));
        assert!(filter.is_excluded("Show.S01/Sample/clip.mkv"));
        assert!(filter.is_excluded("setup.exe"));
        assert!(filter.is_excluded("Extras/readme.url"));
        assert!(filter.is_excluded("Thumbs.db"));
        assert!(!filter.is_excluded("Show.S01/ep01.mkv"));
        assert!(!filter.is_excluded("Show.S01/Subs/en.srt"));

        let files = vec![
            RemoteFileSpec {
                relative_path: "ep01.mkv".into(),
                remote_path: "tv/Show/ep01.mkv".into(),
                size: 1000,
                modified_at: None,
                etag: None,
            },
            RemoteFileSpec {
                relative_path: "Sample/sample.mkv".into(),
                remote_path: "tv/Show/Sample/sample.mkv".into(),
                size: 50,
                modified_at: None,
                etag: None,
            },
            RemoteFileSpec {
                relative_path: "info.url".into(),
                remote_path: "tv/Show/info.url".into(),
                size: 10,
                modified_at: None,
                etag: None,
            },
        ];

        let kept = filter.filter_files(&files);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].relative_path, "ep01.mkv");
    }
}
