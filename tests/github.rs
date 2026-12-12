//! GitHub sync regression tests against an in-memory fake transport.
//!
//! The fake implements just enough git object semantics (blobs,
//! trees, commits, refs, ancestry) to exercise the real engine:
//! maintainer direct pushes, contributor fork PRs, approval
//! metadata policy, per-language scoping, CAS failures, merges.

#![cfg(feature = "github")]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use fluent_editor::github::client::{
    CompareInfo, GitHubTransport, PrInfo, RepoInfo, TreeEntryInput, TreeInfo, UserInfo,
};
use fluent_editor::github::config::{BranchMode, RemoteConfig, TargetMode};
use fluent_editor::github::manifest::{RemoteEntry, blob_sha1};
use fluent_editor::github::policy::PolicySource;
use fluent_editor::github::sync::{
    SyncRequest, TargetKind, execute_sync, import_catalogs, preview_sync, validate_and_discover,
};
use fluent_editor::project::LocalSyncFile;

#[derive(Clone)]
struct Commit {
    tree_sha: String,
    parents: Vec<String>,
}

#[derive(Clone)]
struct StoredPr {
    head: String,
    info: PrInfo,
}

#[derive(Clone)]
struct FakeRepo {
    owner: String,
    name: String,
    default_branch: String,
    fork: bool,
    parent_full_name: Option<String>,
    refs: BTreeMap<String, String>,
    commits: BTreeMap<String, Commit>,
    trees: BTreeMap<String, BTreeMap<String, String>>,
    blobs: BTreeMap<String, Vec<u8>>,
    prs: Vec<StoredPr>,
    next_commit: u64,
    next_pr: u64,
}

fn tree_sha_of(snapshot: &BTreeMap<String, String>) -> String {
    let mut text = String::new();
    for (path, sha) in snapshot {
        text.push_str(path);
        text.push('=');
        text.push_str(sha);
        text.push('\n');
    }
    blob_sha1(text.as_bytes())
}

impl FakeRepo {
    fn register_tree(&mut self, snapshot: &BTreeMap<String, String>) -> String {
        let sha = tree_sha_of(snapshot);
        self.trees.insert(sha.clone(), snapshot.clone());
        // Register every subtree under relative keys for shallow walks.
        let mut dirs: BTreeSet<String> = BTreeSet::new();
        for path in snapshot.keys() {
            let mut parts: Vec<&str> = path.split('/').collect();
            parts.pop();
            let mut prefix = String::new();
            for part in parts {
                prefix = if prefix.is_empty() {
                    part.to_string()
                } else {
                    format!("{prefix}/{part}")
                };
                dirs.insert(prefix.clone());
            }
        }
        for dir in dirs {
            let sub: BTreeMap<String, String> = snapshot
                .iter()
                .filter_map(|(p, s)| {
                    p.strip_prefix(&format!("{dir}/"))
                        .map(|rel| (rel.to_string(), s.clone()))
                })
                .collect();
            let sub_sha = tree_sha_of(&sub);
            self.trees.insert(sub_sha, sub);
        }
        sha
    }

    fn snapshot_of(&self, sha: &str) -> Option<BTreeMap<String, String>> {
        if let Some(commit) = self.commits.get(sha) {
            self.trees.get(&commit.tree_sha).cloned()
        } else {
            self.trees.get(sha).cloned()
        }
    }

    fn ancestors(&self, start: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut queue = VecDeque::from([start.to_string()]);
        while let Some(cur) = queue.pop_front() {
            if !seen.insert(cur.clone()) {
                continue;
            }
            if let Some(commit) = self.commits.get(&cur) {
                queue.extend(commit.parents.iter().cloned());
            }
        }
        seen
    }

    fn info(&self) -> RepoInfo {
        RepoInfo {
            owner: self.owner.clone(),
            name: self.name.clone(),
            default_branch: self.default_branch.clone(),
            fork: self.fork,
            parent_full_name: self.parent_full_name.clone(),
            admin: false,
            maintain: false,
            push: false,
            pull: false,
        }
    }
}

struct FakeTransport {
    repos: Mutex<BTreeMap<(String, String), FakeRepo>>,
    user: String,
    permission: Option<String>,
    fail_updates: AtomicUsize,
}

impl FakeTransport {
    fn with_repo(
        user: &str,
        permission: Option<&str>,
        owner: &str,
        repo: &str,
        files: &[(&str, &str)],
    ) -> Self {
        let mut fake_repo = FakeRepo {
            owner: owner.to_string(),
            name: repo.to_string(),
            default_branch: "main".into(),
            fork: false,
            parent_full_name: None,
            refs: BTreeMap::new(),
            commits: BTreeMap::new(),
            trees: BTreeMap::new(),
            blobs: BTreeMap::new(),
            prs: Vec::new(),
            next_commit: 1,
            next_pr: 1,
        };
        let mut snapshot = BTreeMap::new();
        for (path, text) in files {
            let sha = blob_sha1(text.as_bytes());
            fake_repo
                .blobs
                .insert(sha.clone(), text.as_bytes().to_vec());
            snapshot.insert((*path).to_string(), sha);
        }
        let tree_sha = fake_repo.register_tree(&snapshot);
        let commit_sha = format!("c{}", fake_repo.next_commit);
        fake_repo.next_commit += 1;
        fake_repo.commits.insert(
            commit_sha.clone(),
            Commit {
                tree_sha,
                parents: Vec::new(),
            },
        );
        fake_repo.refs.insert("main".into(), commit_sha);
        let mut repos = BTreeMap::new();
        repos.insert((owner.to_string(), repo.to_string()), fake_repo);
        Self {
            repos: Mutex::new(repos),
            user: user.to_string(),
            permission: permission.map(str::to_string),
            fail_updates: AtomicUsize::new(0),
        }
    }

    fn repo(&self, owner: &str, repo: &str) -> GithubTestResult<FakeRepo> {
        self.repos
            .lock()
            .unwrap()
            .get(&(owner.to_string(), repo.to_string()))
            .cloned()
            .ok_or_else(|| fluent_editor::github::GithubError::NotFound {
                endpoint: format!("GET /repos/{owner}/{repo}"),
                required: "Metadata: Read".into(),
                message: format!("{owner}/{repo}"),
            })
    }

    fn tree_paths(&self, owner: &str, repo: &str, branch: &str) -> BTreeMap<String, String> {
        let repo = self.repo(owner, repo).unwrap();
        let head = repo.refs.get(branch).expect("branch exists");
        let snapshot = repo.snapshot_of(head).unwrap();
        snapshot
            .into_iter()
            .map(|(path, sha)| {
                let text = String::from_utf8(repo.blobs[&sha].clone()).unwrap();
                (path, text)
            })
            .collect()
    }

    fn pr_heads(&self, owner: &str, repo: &str) -> Vec<String> {
        self.repo(owner, repo)
            .unwrap()
            .prs
            .iter()
            .map(|p| p.head.clone())
            .collect()
    }
}

type GithubTestResult<T> = Result<T, fluent_editor::github::GithubError>;

fn not_found(what: &str) -> fluent_editor::github::GithubError {
    fluent_editor::github::GithubError::NotFound {
        endpoint: what.to_string(),
        required: "Contents: Read".into(),
        message: what.to_string(),
    }
}

impl GitHubTransport for FakeTransport {
    fn get_user(&self) -> GithubTestResult<UserInfo> {
        Ok(UserInfo {
            login: self.user.clone(),
        })
    }

    fn get_repo(&self, owner: &str, repo: &str) -> GithubTestResult<RepoInfo> {
        let mut info = self.repo(owner, repo)?.info();
        // Mirror the real API: the repo object's permissions block
        // reflects the authenticated user's role for this repo.
        match self.permission.as_deref() {
            Some("admin") => {
                info.admin = true;
                info.maintain = true;
                info.push = true;
                info.pull = true;
            }
            Some("maintain") => {
                info.maintain = true;
                info.push = true;
                info.pull = true;
            }
            Some("write") => {
                info.push = true;
                info.pull = true;
            }
            Some("read") => {
                info.pull = true;
            }
            _ => {}
        }
        Ok(info)
    }

    fn get_permission(
        &self,
        _owner: &str,
        _repo: &str,
        _user: &str,
    ) -> GithubTestResult<Option<String>> {
        Ok(self.permission.clone())
    }

    fn get_ref_sha(
        &self,
        owner: &str,
        repo: &str,
        branch: &str,
    ) -> GithubTestResult<Option<String>> {
        Ok(self.repo(owner, repo)?.refs.get(branch).cloned())
    }

    fn create_ref(&self, owner: &str, repo: &str, branch: &str, sha: &str) -> GithubTestResult<()> {
        let mut repos = self.repos.lock().unwrap();
        let repo = repos
            .get_mut(&(owner.into(), repo.into()))
            .ok_or_else(|| not_found("repo"))?;
        if repo.refs.contains_key(branch) {
            return Err(fluent_editor::github::GithubError::Http {
                status: 422,
                endpoint: "POST /repos/{owner}/{repo}/git/refs".into(),
                required: "Contents: Read and write".into(),
                message: "Reference already exists".into(),
            });
        }
        repo.refs.insert(branch.into(), sha.into());
        Ok(())
    }

    fn update_ref(
        &self,
        owner: &str,
        repo: &str,
        branch: &str,
        new_sha: &str,
    ) -> GithubTestResult<()> {
        if self.fail_updates.load(Ordering::SeqCst) > 0 {
            self.fail_updates.fetch_sub(1, Ordering::SeqCst);
            return Err(fluent_editor::github::GithubError::HeadMoved(
                "simulated race".into(),
            ));
        }
        let mut repos = self.repos.lock().unwrap();
        let repo = repos
            .get_mut(&(owner.into(), repo.into()))
            .ok_or_else(|| not_found("repo"))?;
        let old = repo
            .refs
            .get(branch)
            .cloned()
            .ok_or_else(|| not_found("branch"))?;
        if !repo.ancestors(new_sha).contains(&old) {
            return Err(fluent_editor::github::GithubError::HeadMoved(
                "update is not a fast-forward".into(),
            ));
        }
        repo.refs.insert(branch.into(), new_sha.into());
        Ok(())
    }

    fn get_tree(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
        recursive: bool,
    ) -> GithubTestResult<TreeInfo> {
        let mut repos = self.repos.lock().unwrap();
        let fake_repo = repos
            .get_mut(&(owner.into(), repo.into()))
            .ok_or_else(|| not_found("repo"))?;
        let snapshot = fake_repo
            .snapshot_of(sha)
            .ok_or_else(|| not_found("tree"))?;
        if recursive {
            let entries = snapshot
                .iter()
                .map(|(path, blob)| RemoteEntry {
                    path: path.clone(),
                    sha: blob.clone(),
                    size: fake_repo.blobs.get(blob).map(Vec::len).unwrap_or(0) as u64,
                    mode: "100644".into(),
                    kind: "blob".into(),
                })
                .collect();
            return Ok(TreeInfo {
                sha: sha.to_string(),
                truncated: false,
                entries,
            });
        }
        // Shallow: group by first segment.
        let mut segments: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (path, blob) in &snapshot {
            let seg = path.split('/').next().unwrap_or(path).to_string();
            segments
                .entry(seg)
                .or_default()
                .push((path.clone(), blob.clone()));
        }
        let mut entries = Vec::new();
        for (seg, items) in segments {
            if items.len() == 1 && !items[0].0.contains('/') {
                entries.push(RemoteEntry {
                    path: seg,
                    sha: items[0].1.clone(),
                    size: fake_repo.blobs.get(&items[0].1).map(Vec::len).unwrap_or(0) as u64,
                    mode: "100644".into(),
                    kind: "blob".into(),
                });
            } else {
                let sub: BTreeMap<String, String> = items
                    .into_iter()
                    .map(|(p, s)| (p[seg.len() + 1..].to_string(), s))
                    .collect();
                let sub_sha = fake_repo.register_tree(&sub);
                entries.push(RemoteEntry {
                    path: seg,
                    sha: sub_sha,
                    size: 0,
                    mode: "040000".into(),
                    kind: "tree".into(),
                });
            }
        }
        Ok(TreeInfo {
            sha: sha.to_string(),
            truncated: false,
            entries,
        })
    }

    fn get_commit_tree(
        &self,
        owner: &str,
        repo: &str,
        commit_sha: &str,
    ) -> GithubTestResult<String> {
        let fake_repo = self.repo(owner, repo)?;
        fake_repo
            .commits
            .get(commit_sha)
            .map(|c| c.tree_sha.clone())
            .ok_or_else(|| not_found("commit"))
    }

    fn get_blob_bytes(&self, owner: &str, repo: &str, sha: &str) -> GithubTestResult<Vec<u8>> {
        let fake_repo = self.repo(owner, repo)?;
        fake_repo
            .blobs
            .get(sha)
            .cloned()
            .ok_or_else(|| not_found("blob"))
    }

    fn create_blob(&self, owner: &str, repo: &str, contents: &[u8]) -> GithubTestResult<String> {
        let sha = blob_sha1(contents);
        let mut repos = self.repos.lock().unwrap();
        let fake_repo = repos
            .get_mut(&(owner.into(), repo.into()))
            .ok_or_else(|| not_found("repo"))?;
        fake_repo.blobs.insert(sha.clone(), contents.to_vec());
        Ok(sha)
    }

    fn create_tree(
        &self,
        owner: &str,
        repo: &str,
        base_tree: Option<&str>,
        entries: &[TreeEntryInput],
    ) -> GithubTestResult<String> {
        let mut repos = self.repos.lock().unwrap();
        let fake_repo = repos
            .get_mut(&(owner.into(), repo.into()))
            .ok_or_else(|| not_found("repo"))?;
        let mut snapshot = match base_tree {
            Some(tree) => fake_repo
                .trees
                .get(tree)
                .cloned()
                .ok_or_else(|| not_found("base tree"))?,
            None => BTreeMap::new(),
        };
        for entry in entries {
            match &entry.sha {
                Some(sha) => {
                    snapshot.insert(entry.path.clone(), sha.clone());
                }
                None => {
                    snapshot.remove(&entry.path);
                }
            }
        }
        Ok(fake_repo.register_tree(&snapshot))
    }

    fn create_commit(
        &self,
        owner: &str,
        repo: &str,
        _message: &str,
        tree: &str,
        parents: &[&str],
    ) -> GithubTestResult<String> {
        let mut repos = self.repos.lock().unwrap();
        let fake_repo = repos
            .get_mut(&(owner.into(), repo.into()))
            .ok_or_else(|| not_found("repo"))?;
        if !fake_repo.trees.contains_key(tree) {
            return Err(not_found("tree"));
        }
        for parent in parents {
            if !fake_repo.commits.contains_key(*parent) {
                return Err(not_found("parent commit"));
            }
        }
        let sha = format!("c{}", fake_repo.next_commit);
        fake_repo.next_commit += 1;
        fake_repo.commits.insert(
            sha.clone(),
            Commit {
                tree_sha: tree.into(),
                parents: parents.iter().map(|s| (*s).to_string()).collect(),
            },
        );
        Ok(sha)
    }

    fn compare(
        &self,
        owner: &str,
        repo: &str,
        base: &str,
        head: &str,
    ) -> GithubTestResult<CompareInfo> {
        let fake_repo = self.repo(owner, repo)?;
        let (head_owner, head_branch) = match head.split_once(':') {
            Some((user, branch)) => (user.to_string(), branch.to_string()),
            None => (owner.to_string(), head.to_string()),
        };
        let head_repo = if head_owner == owner && head.split_once(':').is_none() {
            fake_repo.clone()
        } else {
            self.repo(&head_owner, repo)?
        };
        let resolve = |repo: &FakeRepo, reference: &str| -> String {
            repo.refs
                .get(reference)
                .cloned()
                .unwrap_or_else(|| reference.to_string())
        };
        let base_sha = resolve(&fake_repo, base);
        let head_sha = resolve(&head_repo, &head_branch);
        let base_anc = fake_repo.ancestors(&base_sha);
        // Fork clones share commit ids in this fake, so ancestry
        // sets are comparable across the clone.
        let head_anc = head_repo.ancestors(&head_sha);
        let ahead = head_anc.difference(&base_anc).count() as u64;
        let behind = base_anc.difference(&head_anc).count() as u64;
        let merge_base = {
            let mut queue = VecDeque::from([head_sha.clone()]);
            let mut seen = BTreeSet::new();
            let mut found = head_sha.clone();
            while let Some(cur) = queue.pop_front() {
                if !seen.insert(cur.clone()) {
                    continue;
                }
                if base_anc.contains(&cur) {
                    found = cur;
                    break;
                }
                if let Some(commit) = head_repo.commits.get(&cur) {
                    queue.extend(commit.parents.iter().cloned());
                }
            }
            found
        };
        let status = if ahead == 0 && behind == 0 {
            "identical"
        } else if behind == 0 {
            "ahead"
        } else if ahead == 0 {
            "behind"
        } else {
            "diverged"
        };
        Ok(CompareInfo {
            merge_base_sha: merge_base,
            status: status.into(),
            ahead_by: ahead,
            behind_by: behind,
        })
    }

    fn ensure_fork(
        &self,
        upstream_owner: &str,
        upstream_repo: &str,
        username: &str,
    ) -> GithubTestResult<RepoInfo> {
        let mut repos = self.repos.lock().unwrap();
        let key = (username.to_string(), upstream_repo.to_string());
        if let Some(existing) = repos.get(&key) {
            return Ok(existing.info());
        }
        let source = repos
            .get(&(upstream_owner.into(), upstream_repo.into()))
            .cloned()
            .ok_or_else(|| not_found("upstream"))?;
        let mut fork = source;
        fork.owner = username.to_string();
        fork.fork = true;
        fork.parent_full_name = Some(format!("{upstream_owner}/{upstream_repo}"));
        let info = fork.info();
        repos.insert(key, fork);
        Ok(info)
    }

    fn list_open_prs(&self, owner: &str, repo: &str, head: &str) -> GithubTestResult<Vec<PrInfo>> {
        Ok(self
            .repo(owner, repo)?
            .prs
            .iter()
            .filter(|p| p.head == head)
            .map(|p| p.info.clone())
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    fn create_pr(
        &self,
        owner: &str,
        repo: &str,
        title: &str,
        head: &str,
        base: &str,
        _body: &str,
        _draft: bool,
        _maintainer_can_modify: bool,
    ) -> GithubTestResult<PrInfo> {
        let mut repos = self.repos.lock().unwrap();
        let fake_repo = repos
            .get_mut(&(owner.into(), repo.into()))
            .ok_or_else(|| not_found("repo"))?;
        if fake_repo.prs.iter().any(|p| p.head == head) {
            return Err(fluent_editor::github::GithubError::Http {
                status: 422,
                endpoint: "POST /repos/{owner}/{repo}/pulls".into(),
                required: "Pull requests: Read and write".into(),
                message: "A pull request already exists".into(),
            });
        }
        let number = fake_repo.next_pr;
        fake_repo.next_pr += 1;
        let info = PrInfo {
            number,
            html_url: format!("https://github.com/{owner}/{repo}/pull/{number}"),
            title: title.to_string(),
        };
        fake_repo.prs.push(StoredPr {
            head: head.to_string(),
            info: info.clone(),
        });
        let _ = base;
        Ok(info)
    }
}

fn local_file(path: &str, text: &str) -> LocalSyncFile {
    LocalSyncFile {
        relative_path: PathBuf::from(path),
        text: text.to_string(),
    }
}

fn request(config: RemoteConfig, locale: Option<&str>, files: Vec<LocalSyncFile>) -> SyncRequest {
    SyncRequest {
        config,
        locale: locale.map(str::to_string),
        local_files: files,
        local_locales_root_rel: "locales".into(),
        local_single_locale: false,
        state: fluent_editor::github::state::SyncState::new(),
    }
}

const EN: &str = "hello = Hello\na = A\nb = B\n";
const FR_BASE: &str = "hello = Bonjour\na = A-fr\nb = B-fr\n";
const FR_CHANGED: &str = "hello = Salut\na = A-fr\nb = B-fr\n";
const APPROVALS: &str = "{\n  \"version\": 1,\n  \"locale\": \"fr\",\n  \"catalog\": \"app.ftl\",\n  \"source_locale\": \"en-US\",\n  \"approvals\": {\n    \"hello\": {\n      \"source_hash\": \"0000000000000001\",\n      \"translation_hash\": \"0000000000000002\"\n    }\n  }\n}\n";

#[test]
fn maintainer_pushes_direct_branch_and_opens_pr_without_approvals() {
    let transport = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
            ("src/main.rs", "fn main() {}\n"),
        ],
    );
    let config = RemoteConfig::new("acme", "app");
    let req = request(
        config,
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_CHANGED),
            local_file("locales/fr/app.approvals.json", APPROVALS),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert_eq!(preview.target.kind, TargetKind::Direct);
    assert_eq!(preview.policy.source, PolicySource::DefaultLocal);
    assert!(!preview.policy.shared_metadata);
    assert_eq!(preview.uploads, vec!["locales/fr/app.ftl".to_string()]);

    let outcome = execute_sync(&transport, &req, &preview.fingerprint, "", true, false).unwrap();
    assert!(outcome.commit_sha.is_some());
    assert_eq!(outcome.pr.as_ref().unwrap().number, 1);
    let branch_tree = transport.tree_paths("acme", "app", "fluent-editor/translations");
    assert_eq!(branch_tree["locales/fr/app.ftl"], FR_CHANGED);
    assert!(
        !branch_tree.contains_key("locales/fr/app.approvals.json"),
        "local approval metadata must never enter the PR: {branch_tree:?}"
    );
    assert_eq!(
        transport.pr_heads("acme", "app"),
        vec!["fluent-editor/translations".to_string()]
    );
    // Upstream main is untouched.
    assert_eq!(
        transport.tree_paths("acme", "app", "main")["locales/fr/app.ftl"],
        FR_BASE
    );
}

#[test]
fn contributor_pushes_to_fork_and_opens_cross_repo_pr() {
    let transport = FakeTransport::with_repo(
        "contrib",
        Some("read"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
        ],
    );
    let config = RemoteConfig::new("acme", "app");
    let req = request(
        config,
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_CHANGED),
            local_file("locales/fr/app.approvals.json", APPROVALS),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert_eq!(preview.target.kind, TargetKind::Fork);
    let outcome = execute_sync(&transport, &req, &preview.fingerprint, "", true, false).unwrap();
    assert!(outcome.commit_sha.is_some());
    assert_eq!(
        transport.pr_heads("acme", "app"),
        vec!["contrib:fluent-editor/translations".to_string()]
    );
    let fork_tree = transport.tree_paths("contrib", "app", "fluent-editor/translations");
    assert_eq!(fork_tree["locales/fr/app.ftl"], FR_CHANGED);
    assert!(!fork_tree.contains_key("locales/fr/app.approvals.json"));
    // Upstream has no translation branch at all.
    assert!(
        transport
            .get_ref_sha("acme", "app", "fluent-editor/translations")
            .unwrap()
            .is_none()
    );
}

#[test]
fn shared_approvals_only_when_upstream_policy_enables_them() {
    // Explicit opt-in via the repository policy file.
    let transport = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            (
                ".fluent-editor/github-policy.json",
                "{\"version\":1,\"shared_metadata\":true}\n",
            ),
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
        ],
    );
    let req = request(
        RemoteConfig::new("acme", "app"),
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_CHANGED),
            local_file("locales/fr/app.approvals.json", APPROVALS),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert!(preview.policy.shared_metadata);
    assert_eq!(preview.policy.source, PolicySource::ExplicitConfig);
    assert!(
        preview
            .uploads
            .contains(&"locales/fr/app.approvals.json".to_string())
    );
    let outcome = execute_sync(&transport, &req, &preview.fingerprint, "", false, false).unwrap();
    assert!(outcome.pr.is_none());
    let tree = transport.tree_paths("acme", "app", "fluent-editor/translations");
    assert_eq!(tree["locales/fr/app.approvals.json"], APPROVALS);

    // Existing tracked approvals (no policy file) are respected too.
    let tracked = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
            ("locales/fr/app.approvals.json", APPROVALS),
        ],
    );
    let preview = preview_sync(&tracked, &req).unwrap();
    assert!(preview.policy.shared_metadata);
    assert_eq!(preview.policy.source, PolicySource::ExistingSharedFiles);

    // An explicit opt-out wins over tracked files.
    let opted_out = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            (
                ".fluent-editor/github-policy.json",
                "{\"version\":1,\"shared_metadata\":false}\n",
            ),
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
            ("locales/fr/app.approvals.json", APPROVALS),
        ],
    );
    let preview = preview_sync(&opted_out, &req).unwrap();
    assert!(!preview.policy.shared_metadata);
    assert_eq!(preview.policy.source, PolicySource::ExplicitConfig);
    assert!(
        !preview
            .uploads
            .contains(&"locales/fr/app.approvals.json".to_string())
    );
}

#[test]
fn per_language_branch_syncs_only_that_locale() {
    let transport = FakeTransport::with_repo(
        "maira",
        Some("maintain"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
            ("locales/de/app.ftl", "hello = Hallo\n"),
        ],
    );
    let mut config = RemoteConfig::new("acme", "app");
    config.branch_mode = BranchMode::PerLocale {
        prefix: "fluent-editor/".into(),
    };
    let req = request(
        config,
        Some("fr"),
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_CHANGED),
            local_file("locales/de/app.ftl", "hello = Servus\n"),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert_eq!(preview.branch, "fluent-editor/fr");
    assert_eq!(preview.uploads, vec!["locales/fr/app.ftl".to_string()]);
    assert_eq!(
        preview.other_locale_changes,
        vec!["locales/de/app.ftl".to_string()]
    );
    let outcome = execute_sync(&transport, &req, &preview.fingerprint, "", true, false).unwrap();
    assert!(outcome.commit_sha.is_some());
    let tree = transport.tree_paths("acme", "app", "fluent-editor/fr");
    assert_eq!(tree["locales/fr/app.ftl"], FR_CHANGED);
    assert_eq!(tree["locales/de/app.ftl"], "hello = Hallo\n");
}

#[test]
fn head_moved_between_preview_and_push_refuses_then_recovers() {
    let transport = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
        ],
    );
    let req = request(
        RemoteConfig::new("acme", "app"),
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_CHANGED),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    transport.fail_updates.store(1, Ordering::SeqCst);
    let err = execute_sync(&transport, &req, &preview.fingerprint, "", false, false).unwrap_err();
    assert!(
        matches!(err, fluent_editor::github::GithubError::HeadMoved(_)),
        "{err}"
    );
    // Refresh the preview and retry succeeds.
    let preview2 = preview_sync(&transport, &req).unwrap();
    let outcome = execute_sync(&transport, &req, &preview2.fingerprint, "", false, false).unwrap();
    assert!(outcome.commit_sha.is_some());
}

#[test]
fn manual_directory_and_source_language_are_honored() {
    let transport = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            ("apps/web/locales/en-US/app.ftl", EN),
            ("apps/web/locales/fr/app.ftl", FR_BASE),
            ("other/locales/de/app.ftl", "hello = Hallo\n"),
        ],
    );
    let mut config = RemoteConfig::new("acme", "app");
    config.directory = Some("apps/web".into());
    config.source_locale = Some("fr".into());
    let info = validate_and_discover(&transport, &config).unwrap();
    assert_eq!(info.discovered.directory, "apps/web");
    assert_eq!(info.source_locale, "fr");
    assert_eq!(info.discovered.locales, vec!["en-US", "fr"]);

    let req = request(
        config,
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_CHANGED),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert_eq!(preview.layout.directory, "apps/web");
    assert_eq!(preview.source_locale, "fr");
    assert_eq!(
        preview.uploads,
        vec!["apps/web/locales/fr/app.ftl".to_string()]
    );
}

fn push_change(
    transport: &FakeTransport,
    owner: &str,
    repo: &str,
    branch: &str,
    path: &str,
    text: &str,
) {
    let head = transport.get_ref_sha(owner, repo, branch).unwrap().unwrap();
    let tree = transport.get_commit_tree(owner, repo, &head).unwrap();
    let blob = transport.create_blob(owner, repo, text.as_bytes()).unwrap();
    let new_tree = transport
        .create_tree(
            owner,
            repo,
            Some(&tree),
            &[TreeEntryInput {
                path: path.into(),
                sha: Some(blob),
            }],
        )
        .unwrap();
    let commit = transport
        .create_commit(owner, repo, "upstream change", &new_tree, &[&head])
        .unwrap();
    transport.update_ref(owner, repo, branch, &commit).unwrap();
}

#[test]
fn disjoint_both_changed_merge_and_conflicting_change_blocks() {
    let transport = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
        ],
    );
    // Translation branch created upstream with b changed remotely.
    let main_head = transport
        .get_ref_sha("acme", "app", "main")
        .unwrap()
        .unwrap();
    transport
        .create_ref("acme", "app", "fluent-editor/translations", &main_head)
        .unwrap();
    push_change(
        &transport,
        "acme",
        "app",
        "fluent-editor/translations",
        "locales/fr/app.ftl",
        "hello = Bonjour\na = A-fr\nb = B-remote\n",
    );
    // Local changed only `a`: clean merge.
    let req = request(
        RemoteConfig::new("acme", "app"),
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file(
                "locales/fr/app.ftl",
                "hello = Bonjour\na = A-local\nb = B-fr\n",
            ),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert!(preview.conflicts.is_empty(), "{:?}", preview.conflicts);
    assert_eq!(preview.merges, vec!["locales/fr/app.ftl".to_string()]);
    let outcome = execute_sync(&transport, &req, &preview.fingerprint, "", false, false).unwrap();
    let merged_local = outcome
        .downloads
        .iter()
        .find(|d| d.repo_path == "locales/fr/app.ftl")
        .unwrap()
        .text
        .clone()
        .unwrap();
    assert!(merged_local.contains("a = A-local"), "{merged_local}");
    assert!(merged_local.contains("b = B-remote"), "{merged_local}");

    // Now local edits the same part `b` differently: conflict blocks.
    let req2 = request(
        RemoteConfig::new("acme", "app"),
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file(
                "locales/fr/app.ftl",
                "hello = Bonjour\na = A-local\nb = B-local\n",
            ),
        ],
    );
    let preview2 = preview_sync(&transport, &req2).unwrap();
    assert!(!preview2.conflicts.is_empty());
    assert!(
        preview2
            .conflicts
            .iter()
            .any(|c| c.entry_key.as_deref() == Some("b"))
    );
    let err = execute_sync(&transport, &req2, &preview2.fingerprint, "", false, false).unwrap_err();
    assert!(
        matches!(err, fluent_editor::github::GithubError::Conflict(_)),
        "{err}"
    );
}

#[test]
fn download_pulls_new_remote_locale() {
    let transport = FakeTransport::with_repo(
        "maira",
        Some("write"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
            ("locales/de/app.ftl", "hello = Hallo\n"),
        ],
    );
    let req = request(
        RemoteConfig::new("acme", "app"),
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_BASE),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert_eq!(preview.downloads, vec!["locales/de/app.ftl".to_string()]);
    let outcome = execute_sync(&transport, &req, &preview.fingerprint, "", true, false).unwrap();
    assert!(outcome.commit_sha.is_none(), "nothing to push");
    assert_eq!(outcome.downloads.len(), 1);
    assert_eq!(
        outcome.downloads[0].text.as_deref(),
        Some("hello = Hallo\n")
    );
}

#[test]
fn import_downloads_only_catalogs_and_respects_policy() {
    // Default: approvals and non-catalog files stay out of the import,
    // and importing creates nothing upstream.
    let transport = FakeTransport::with_repo(
        "contrib",
        Some("read"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
            ("src/main.rs", "fn main() {}\n"),
        ],
    );
    let mut config = RemoteConfig::new("acme", "app");
    config.source_locale = Some("fr".into());
    let outcome = import_catalogs(&transport, &config).unwrap();
    assert_eq!(outcome.source_locale, "fr");
    assert!(!outcome.policy.shared_metadata);
    let paths: Vec<String> = outcome.files.iter().map(|f| f.repo_path.clone()).collect();
    assert_eq!(
        paths,
        vec![
            "locales/en-US/app.ftl".to_string(),
            "locales/fr/app.ftl".to_string()
        ]
    );
    let fr = outcome
        .files
        .iter()
        .find(|f| f.repo_path == "locales/fr/app.ftl")
        .unwrap();
    assert_eq!(fr.local_rel, PathBuf::from("locales/fr/app.ftl"));
    assert_eq!(fr.text, FR_BASE);
    assert!(outcome.blob_shas.contains_key("locales/fr/app.ftl"));
    // Read-only: no branch or fork was created by importing.
    assert!(
        transport
            .get_ref_sha("acme", "app", "fluent-editor/translations")
            .unwrap()
            .is_none()
    );
    assert!(transport.get_repo("contrib", "app").is_err());

    // Shared-metadata opt-in brings approvals along.
    let shared = FakeTransport::with_repo(
        "contrib",
        Some("read"),
        "acme",
        "app",
        &[
            (
                ".fluent-editor/github-policy.json",
                "{\"version\":1,\"shared_metadata\":true}\n",
            ),
            ("apps/i18n/en-US/app.ftl", EN),
            ("apps/i18n/fr/app.ftl", FR_BASE),
            ("apps/i18n/fr/app.approvals.json", APPROVALS),
        ],
    );
    let mut manual = RemoteConfig::new("acme", "app");
    manual.directory = Some("apps".into());
    let outcome = import_catalogs(&shared, &manual).unwrap();
    assert!(outcome.policy.shared_metadata);
    assert_eq!(outcome.config.directory.as_deref(), Some("apps"));
    assert_eq!(outcome.config.locales_root_rel.as_deref(), Some("i18n"));
    assert!(
        outcome
            .files
            .iter()
            .any(|f| f.repo_path.ends_with("app.approvals.json"))
    );
    assert!(
        outcome
            .files
            .iter()
            .any(|f| f.local_rel.as_path() == std::path::Path::new("i18n/fr/app.ftl"))
    );
}

#[test]
fn target_mode_override_forces_fork_for_maintainers() {
    let transport = FakeTransport::with_repo(
        "maira",
        Some("admin"),
        "acme",
        "app",
        &[
            ("locales/en-US/app.ftl", EN),
            ("locales/fr/app.ftl", FR_BASE),
        ],
    );
    let mut config = RemoteConfig::new("acme", "app");
    config.target_mode = TargetMode::Fork;
    let req = request(
        config,
        None,
        vec![
            local_file("locales/en-US/app.ftl", EN),
            local_file("locales/fr/app.ftl", FR_CHANGED),
        ],
    );
    let preview = preview_sync(&transport, &req).unwrap();
    assert_eq!(preview.target.kind, TargetKind::Fork);
}

#[test]
fn connection_config_and_sync_state_restore_on_reopen() {
    use fluent_editor::github::config::{load_config, save_config};
    use fluent_editor::github::state::{BranchState, SyncState, load_state, save_state};
    use fluent_editor::project::Project;

    let root =
        std::env::temp_dir().join(format!("fluent-editor-restore-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for locale in ["en-US", "fr"] {
        let dir = root.join("locales").join(locale);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.ftl"), "hello = Hello\n").unwrap();
    }

    let mut config = RemoteConfig::new("acme", "app");
    config.directory = Some("apps/web".into());
    config.locales_root_rel = Some("locales".into());
    config.source_locale = Some("fr".into());
    config.branch_mode = BranchMode::PerLocale {
        prefix: "fluent-editor/".into(),
    };
    save_config(&root, &config).unwrap();

    let mut state = SyncState::new();
    state.branches.insert(
        "fluent-editor/fr".into(),
        BranchState {
            last_synced_commit: "abc123".into(),
            files: BTreeMap::from([("apps/web/locales/fr/app.ftl".into(), "def456".into())]),
        },
    );
    save_state(&root, &state).unwrap();

    // The persisted JSON contains connection settings and state —
    // and never anything resembling a token.
    let config_text = std::fs::read_to_string(root.join(".fluent-editor/github.json")).unwrap();
    assert!(config_text.contains("\"owner\": \"acme\""), "{config_text}");
    assert!(!config_text.contains("github_pat"), "{config_text}");
    assert!(!config_text.contains("token"), "{config_text}");

    // Reopening the project (fresh loads, as after a restart)
    // restores both.
    let _project = Project::open(&root).unwrap();
    let restored = load_config(&root).expect("config restored");
    assert_eq!(restored.owner, "acme");
    assert_eq!(restored.repo, "app");
    assert_eq!(restored.directory.as_deref(), Some("apps/web"));
    assert_eq!(restored.source_locale.as_deref(), Some("fr"));
    assert_eq!(restored.branch_for(Some("fr")).unwrap(), "fluent-editor/fr");
    let restored_state = load_state(&root);
    assert_eq!(
        restored_state
            .branch("fluent-editor/fr")
            .unwrap()
            .last_synced_commit,
        "abc123"
    );
    assert_eq!(
        restored_state.branch("fluent-editor/fr").unwrap().files["apps/web/locales/fr/app.ftl"],
        "def456"
    );
    let _ = std::fs::remove_dir_all(&root);
}
