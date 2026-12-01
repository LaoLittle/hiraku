use std::collections::HashMap;
use hiraku_script::Value;
use crate::{script::{story::StoryRuntime, ui::UiPayload}, state::StoredValue, texture::TextureCatalog, ui::{ScreenTexture, UiEffect}, vfs::HdpVfs};
use super::{Control, controls::matches_art};

pub(super) enum Action { Click(usize), Wait }

pub(super) struct Site {
    path: String,
    key: String,
    pub book: bool,
    pub force_wait: bool,
    goal: Option<String>,
    // Real values sent to the screen; never used to construct a response.
    results: Vec<Vec<String>>,
    selected_art: Option<ScreenTexture>,
    expected_evidence: Option<String>,
    submitted_evidence: Option<String>,
    sequence_rule: Option<usize>,
}

impl Site {
    pub(super) fn observe_confirmation(&mut self, path: &str, args: &[UiPayload], story: &StoryRuntime, textures: &TextureCatalog) -> Result<(), String> {
        if !self.book || !path.ends_with("/evidence-confirm.ui.hks") { return Ok(()); }
        let args = args.first().ok_or_else(|| format!("{}: confirmation has no evidence argument", self.key))?;
        let payload = story.decode_ui_payload(args)?;
        let id = field(&payload, "evidence").and_then(text).ok_or_else(|| format!("{}: confirmation has no bound evidence", self.key))?;
        if !self.selected_art.as_ref().is_some_and(|art| matches_art(art, textures, id))
            || self.expected_evidence.as_deref().is_some_and(|expected| expected != id) {
            return Err(format!("{}: confirmation bound {id:?}, clicked {:?}, expected {:?}", self.key, self.selected_art, self.expected_evidence));
        }
        self.submitted_evidence = Some(id.to_owned());
        Ok(())
    }
}

struct Rule { story: String, ui: String, targets: Vec<String>, cursor: usize }
pub(super) struct Route {
    visits: HashMap<String, HashMap<String, usize>>,
    rules: Result<Vec<Rule>, String>,
    trace: bool,
    source: Option<(String, String)>,
}
impl Default for Route {
    fn default() -> Self {
        let rules = std::env::var("HIRAKU_PLAY_ROUTE").unwrap_or_default().lines().map(str::trim).filter(|s| !s.is_empty()).map(|row| {
            let mut fields = row.splitn(3, '|').map(str::trim);
            let (Some(story), Some(ui), Some(target)) = (fields.next(), fields.next(), fields.next()) else { return Err(format!("invalid HIRAKU_PLAY_ROUTE line: {row}")); };
            let targets: Vec<_> = target.split('>').map(|s| s.trim().to_owned()).collect();
            if targets.iter().any(String::is_empty) { return Err(format!("empty route target: {row}")); }
            Ok(Rule { story: story.into(), ui: ui.into(), targets, cursor: 0 })
        }).collect();
        Self { visits: HashMap::new(), rules, trace: std::env::var_os("HIRAKU_PLAY_TRACE").is_some(), source: None }
    }
}

fn quoted(line: &str) -> Option<&str> { line.split('"').nth(1).filter(|s| !s.is_empty()) }
fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v { Value::Map(m) => m.get(key), Value::Typed { value, .. } => field(value, key), _ => None }
}
fn list(v: Option<&Value>) -> &[Value] { if let Some(Value::List(values)) = v { values } else { &[] } }
fn text(v: &Value) -> Option<&str> { if let Value::String(s) = v { Some(s) } else { None } }
fn match_target(label: &str, target: &str) -> bool {
    if ["book/", "Judge", "Objection_"].into_iter().any(|prefix| target.starts_with(prefix)) {
        label.split(" / ").any(|w| w == target)
    } else { label.contains(target) }
}
fn progress_hint(source: &str, offset: usize, book: bool, testimony: bool, question: bool) -> Option<String> {
    let (before, after) = source.split_at_checked(offset)?;
    let guard = |prefix: &str| before.lines().rev().find_map(|line| quoted(line.trim_start().strip_prefix(prefix)?));
    if book {
        // A walkthrough hint directs a click; the item must still exist in the
        // inventory, be materialized and enabled, and actually be confirmed.
        // The VM points at ui.open, just after the actual receiving variable's
        // assignment. A later book in the same trial may bind evidence2, etc.
        let receiver = before.lines().next_back()?.trim_end().strip_suffix('=')?.split_whitespace().last()?;
        let previous = before.rsplit_once("book.ui.hks").map_or(before, |(_, tail)| tail);
        let loop_guard = format!("while {receiver} !=");
        if let Some(id) = previous.lines().rev().find_map(|line| quoted(line.trim_start().strip_prefix(&loop_guard)?)) { return Some(id.into()); }
        let branch = format!("if {receiver} ==");
        let following = after.lines().skip(1).take_while(|line| !line.contains("book.ui.hks"));
        if let Some(goal) = guard("while objection !=") {
            if let Some(id) = following.clone().take_while(|line| line.trim_start().starts_with("var ") || line.trim_start().starts_with(&branch))
                .find_map(|line| {
                    let condition = line.trim().strip_prefix(&branch)?;
                    let (item, assignment) = condition.split_once('{')?;
                    (quoted(assignment) == Some(goal)).then(|| quoted(item)).flatten()
                }) { return Some(id.into()); }
        }
        // Hand-authored trials also compare the returned item directly before
        // their retry dialogue instead of assigning an intermediate route.
        let retry = format!("if {receiver} !=");
        if let Some(id) = following.clone().find_map(|line| quoted(line.trim_start().strip_prefix(&retry)?)) { return Some(id.into()); }
        if let Some(id) = following.take(1).find_map(|line| quoted(line.trim_start().strip_prefix(&branch)?)) { return Some(id.into()); }
    }
    if testimony {
        let goal = guard("while objection !=")?;
        // Only bypass other testimony if the winning route actually appears
        // in a selectable span. Some trials instead require further questions.
        let quoted_goal = format!("\"{goal}\"");
        if source.lines().any(|l| (l.contains("testimonyLink(") || l.contains("testimonyChoices(")) && l.contains(&quoted_goal)) { return Some(goal.into()); }
    }
    if question { return guard("while answer !=").map(str::to_owned); }
    None
}
impl Route {
    pub(super) fn site(&mut self, vfs: &HdpVfs, story: &StoryRuntime, path: &str, args: &[UiPayload]) -> Result<Site, String> {
        let name = story.current_script().or_else(|| story.entry_path()).unwrap_or("");
        let (name, offset) = story.resource_positions().into_iter().find(|(p, _)| p == name).unwrap_or_else(|| (name.into(), 0));
        let book = path.ends_with("/book.ui.hks") && args.first().map(|arg| story.decode_ui_payload(arg))
            .transpose()?.is_some_and(|v| matches!(field(&v, "evidenceSelection"), Some(Value::Bool(true))));
        let testimony = path.contains("testimony") || path.contains("/timed-confirm");
        let question = path.contains("/question");
        let mut results = Vec::new();
        if testimony || question {
            if let Some(arg) = args.first() {
                let v = story.decode_ui_payload(arg)?;
                if path.contains("testimony") {
                    for row in list(field(&v, "rows")) {
                        for span in list(Some(row)) {
                            if field(span, "link").and_then(text).is_some_and(|s| !s.is_empty()) {
                                results.push(list(field(span, "choices")).iter().filter_map(|v| field(v,"result").and_then(text).map(str::to_owned)).collect());
                            }
                        }
                    }
                } else {
                    for c in list(field(&v, if question { "options" } else { "choices" })) {
                        results.push(field(c, "result").and_then(text).into_iter().map(str::to_owned).collect());
                    }
                }
            }
        }
        let goal = if book || testimony || question {
            if self.source.as_ref().is_none_or(|(p, _)| p != &name) {
                self.source = Some((name.clone(), vfs.read_text(&name).map_err(|e| format!("reading route context {name}: {e}"))?));
            }
            self.source.as_ref().and_then(|(_, source)| progress_hint(source, offset, book, testimony, question))
        } else { None };
        Ok(Site { key: format!("{name}@{offset}|{path}"), path: path.into(), book, force_wait: false, goal, results,
            selected_art: None, expected_evidence: None, submitted_evidence: None, sequence_rule: None })
    }

    fn configured(&self, story: &str, path: &str) -> Result<Option<(usize, &Rule)>, String> {
        Ok(self.rules.as_ref().map_err(Clone::clone)?.iter().enumerate().find(|(_,r)| {
            r.cursor < r.targets.len() && story.contains(&r.story) && path.contains(&r.ui)
        }))
    }
    fn count(&self, key: &str, label: &str) -> usize {
        self.visits.get(key).and_then(|counts| counts.get(label)).copied().unwrap_or(0)
    }
    fn mark(&mut self, key: &str, label: &str) -> Result<(), String> {
        let visits = self.visits.entry(key.into()).or_default().entry(label.into()).or_default();
        *visits += 1;
        if *visits > 256 { Err(format!("route repeated {key}: {label} {visits} times")) } else { Ok(()) }
    }
    pub(super) fn choice(&mut self, path: &str, prompt: &str, labels: &[String], enabled: &[bool], params: &[Option<StoredValue>]) -> Result<usize, String> {
        if enabled.len() != labels.len() { return Err(format!("{path}: choice labels/enabled mismatch")); }
        let key = format!("{path}|{prompt}|{labels:?}");
        let choices = labels.iter().enumerate().filter(|(i, _)| enabled[*i]);
        let (i, label) = if let Some((_, rule)) = self.configured(&key, "choice")? {
            let target = rule.targets[rule.cursor].as_str();
            choices.clone().find(|(i,l)| target == format!("#{i}") || match_target(l, target))
                .ok_or_else(|| format!("{key}: route {target:?} is unavailable; enabled={enabled:?}"))?
        } else {
            // The game's choice renderer uses this Bool to display its danger notice.
            choices.min_by_key(|(i,l)| (matches!(params.get(*i), Some(Some(StoredValue::Bool(true)))), self.count(&key, l)))
                .ok_or_else(|| format!("{key}: no enabled choice {enabled:?}"))?
        };
        self.mark(&key, label)?;
        if self.trace { eprintln!("PLAY CHOICE {path} {prompt:?} {labels:?} -> #{i} {label}"); }
        Ok(i)
    }

    // Observe the UI's actual response. In particular, opening a nested
    // confirmation from a testimony span does not consume a walkthrough step.
    pub(super) fn finish(&mut self, site: &Site, story: &StoryRuntime, effect: &UiEffect) -> Result<(), String> {
        if !site.book && site.sequence_rule.is_none() { return Ok(()); }
        let UiEffect::CompleteUi { value } = effect else {
            return Err(format!("{}: expected a confirmed selection, got {effect:?}", site.key));
        };
        let value = story.decode_ui_payload(value)?;
        if site.book {
            let bound = site.submitted_evidence.as_deref().ok_or_else(|| format!("{}: evidence returned without confirmation", site.key))?;
            if text(&value) != Some(bound) { return Err(format!("{}: submitted {bound:?}, returned {value:?}", site.key)); }
            if self.trace { eprintln!("PLAY EVIDENCE {} -> {bound}", site.key); }
        }
        if let Some(index) = site.sequence_rule {
            let rule = &mut self.rules.as_mut().map_err(|error| error.clone())?[index];
            let target = rule.targets[rule.cursor].as_str();
            let actual = text(&value).or_else(|| field(&value, "selection").and_then(text));
            if actual != Some(target) { return Err(format!("{}: expected sequence result {target:?}, returned {value:?}", site.key)); }
            rule.cursor += 1;
        }
        Ok(())
    }

    pub(super) fn action(&mut self, site: &mut Site, controls: &[Control<'_>], textures: &TextureCatalog) -> Result<Action, String> {
        let names: Vec<_> = controls.iter().map(|c| c.label.as_str()).collect();
        let configured = self.configured(&site.key, &site.path)?;
        let target = configured.map(|(_,r)| r.targets[r.cursor].as_str()).or(site.goal.as_deref());
        let sequence = configured.filter(|(_,r)| r.targets.len() > 1 && (site.path.contains("/timed-confirm") || site.path.contains("/question")));
        let find = |needle: &str| controls.iter().position(|c| {
            if site.book && needle.starts_with("book/") {
                c.artwork.is_some_and(|art| matches_art(art, textures, needle))
            } else { match_target(&c.label, needle) }
        });
        let by_result = |t: &str| site.results.iter().take(names.len()).position(|rs| rs.iter().any(|r| r == t));
        let selected = if let Some((_, rule)) = sequence {
            let step = &rule.targets[rule.cursor];
            Some(by_result(step).ok_or_else(|| format!("{}: sequence result {step:?} unavailable: {:?}", site.key, site.results))?)
        } else {
            target.and_then(|t| t.strip_prefix('#').and_then(|s| s.parse::<usize>().ok()).filter(|&i| i < names.len())
                .or_else(|| find(t)).or_else(|| by_result(t)))
        };
        let pick = if names.is_empty() || target == Some("@wait") {
            site.force_wait = target == Some("@wait"); None
        } else if site.book && site.selected_art.is_some() { find("@submit") }
        else if selected.is_some() { selected }
        else if site.book {
            if target.is_some() { find("@next-page") }
            else {
                controls.iter().position(|c| c.artwork.is_some() && self.count(&site.key, &c.label) == 0)
                    .or_else(|| find("@next-page"))
            }
        } else if site.path.ends_with("/book.ui.hks") { find("@close")
        } else if site.path.contains("testimony") {
            if site.goal.is_some() || configured.is_some() { None }
            else { names.iter().enumerate().filter(|(i,l)| self.count(&site.key,l) < site.results.get(*i).map_or(1, |r| r.len().max(1))).min_by_key(|(_,l)| self.count(&site.key,l)).map(|(i,_)| i) }
        } else if site.path.ends_with("/title.ui.hks") { find("newGame") }
        else if site.path.ends_with("/evidence-confirm.ui.hks") {
            Some(names.iter().position(|label| label.split(" / ").any(|w| matches!(w, "确定" | "確認" | "是")))
                .ok_or_else(|| format!("{}: no evidence confirmation action in {names:?}", site.key))?)
        }
        else if site.path.ends_with("/bad-end-menu.ui.hks") { find("返回标题") }
        else if site.path.ends_with("/bad-end.ui.hks") || site.path.contains("credits-") { None }
        else {
            // Prefer novel room/item/answer buttons to generic floor/back controls.
            names.iter().enumerate().min_by_key(|(_,l)| {
                let floor = l.split(" / ").any(|s| matches!(s,"1F"|"2F"|"B1F"));
                let cancel = l.split(" / ").any(|s| s == "返回");
                (cancel, floor, self.count(&site.key,l))
            }).map(|(i,_)| i)
        };
        if self.trace { eprintln!("PLAY UI {} goal={target:?} {:?} -> {:?}", site.key, names, pick.map(|i| (i,names[i]))); }
        if let Some(i) = pick {
            if site.book && let Some(art) = controls[i].artwork {
                site.selected_art = Some(art.clone());
                site.expected_evidence = target.filter(|s| s.starts_with("book/")).map(str::to_owned);
            }
            site.sequence_rule = sequence.map(|(i,_)| i);
            self.mark(&site.key,names[i])?;
            Ok(Action::Click(i))
        }
        else if site.book && !names.is_empty() { Err(format!("{}: evidence {target:?} unavailable: {names:?}",site.key)) }
        else { Ok(Action::Wait) }
    }
}
