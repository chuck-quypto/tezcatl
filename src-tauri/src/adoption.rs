use crate::{
    extraction::{error, Extraction, Proposal},
    vault::{Error, Note, Workspace},
};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdoptedNote {
    pub root: String,
    pub path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptionPlan {
    pub proposal_id: String,
    pub path: String,
    pub append: bool,
    pub before: String,
    pub after: String,
    pub source_warnings: Vec<String>,
    pub resume: bool,
    #[serde(skip)]
    root: String,
    #[serde(skip)]
    proposal_revision: String,
    #[serde(skip)]
    base: Note,
}

#[derive(Debug, Serialize)]
pub struct AdoptionOutcome {
    pub proposal: Proposal,
    pub note: Note,
}

#[derive(Serialize, Deserialize)]
struct Intent {
    root: String,
    path: String,
    base: Note,
    after: String,
    proposal_revision: String,
}

fn compatible_draft(note: &Note, intent: &Intent) -> bool {
    note.draft.as_ref().is_none_or(|draft| {
        draft.text == intent.after
            && draft.revision == intent.base.revision
            && draft.bom == intent.base.bom
            && draft.crlf == intent.base.crlf
    })
}

fn has_marker(note: &Note, id: &str) -> bool {
    let marker = format!("<!-- tezcatl-adoption:{id} -->");
    let legacy = format!("<!-- {}:{id} -->", crate::legacy::ADOPTION_MARKER);
    note.text
        .lines()
        .any(|line| line == marker || line == legacy)
}

fn revision(proposal: &Proposal) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(proposal).map_err(error)?)
    ))
}

pub(crate) fn block(proposal: &Proposal, append: bool) -> String {
    let title = proposal.title.replace(['\r', '\n'], " ");
    let heading = if append { "##" } else { "#" };
    let mut text = format!(
        "<!-- tezcatl-adoption:{} -->\n{heading} {title}\n\n{}\n",
        proposal.id, proposal.body
    );
    if proposal.category != "handoff" {
        text.push_str(&format!("\nGenerated interpretation ({}) from session evidence; sourced claims are not independently verified.\n", proposal.category));
    }
    for (index, item) in proposal.evidence.iter().enumerate() {
        let longest = item
            .quote
            .split(|ch| ch != '`')
            .map(str::len)
            .max()
            .unwrap_or(0);
        let fence = "`".repeat(3.max(longest + 1));
        text.push_str(&format!(
            "\n{} · {} · {} · {}:{} · {}\n",
            if proposal.category == "handoff" {
                "Source reference"
            } else {
                "Quoted evidence"
            },
            item.source
                .identity
                .as_ref()
                .map(|i| i.harness.as_str())
                .unwrap_or("Codex"),
            item.source.role,
            item.source.path,
            item.source.line,
            item.source.session
        ));
        if !item.quote.is_empty() {
            text.push_str(&format!("\n{fence}text\n{}\n{fence}\n", item.quote));
        }
        text.push_str(&format!(
            "\n[Open retained evidence](tezcatl://insight/{}/{index})\n",
            proposal.id
        ));
    }
    text.push_str(&format!(
        "\n{}: {} · run: {} · {}\n<!-- tezcatl-adoption-end:{} -->\n",
        if proposal.category == "handoff" {
            "Preparation"
        } else {
            "Extraction model"
        },
        proposal.model,
        proposal.run,
        proposal.created,
        proposal.id
    ));
    text
}

impl Extraction {
    fn source_warnings(&self, proposal: &Proposal) -> Result<Vec<String>> {
        (0..proposal.evidence.len())
            .map(|index| {
                self.open_evidence(&proposal.id, index)
                    .map(|context| context.warning)
            })
            .collect::<Result<Vec<_>>>()
            .map(|warnings| {
                warnings
                    .into_iter()
                    .filter(|warning| !warning.is_empty())
                    .collect()
            })
    }
    pub fn preview_adoption(
        &self,
        workspace: &Workspace,
        id: &str,
        path: &str,
        append: bool,
    ) -> Result<AdoptionPlan> {
        let path = path.replace('\\', "/");
        let proposal = self.proposal(id)?;
        if proposal.state != "pending" {
            return Err(error("Only a pending proposal can be adopted."));
        }
        let source_warnings = self.source_warnings(&proposal)?;
        if let Some(intent) = self.intent(id)? {
            if workspace.selected_root()? != intent.root || path != intent.path {
                return Err(error(format!("A prepared adoption is retained at {} in {}. Open that vault and destination to recover it.", intent.path, intent.root)));
            }
            let note = workspace.open_note(&intent.path)?;
            if has_marker(&note, id) {
                self.finish_adoption(workspace, id)?;
                return Err(error(
                    "The completed note write was reconciled. This proposal is already adopted.",
                ));
            }
            if note.revision != intent.base.revision || !compatible_draft(&note, &intent) {
                return Err(Error { kind: "conflict", message: "The prepared adoption destination changed. Open its recovery draft and resolve the disk conflict before continuing.".into() });
            }
            return Ok(AdoptionPlan {
                proposal_id: id.into(),
                path,
                append: !intent.base.missing,
                before: intent.base.text.clone(),
                after: intent.after,
                source_warnings,
                resume: true,
                root: intent.root,
                proposal_revision: intent.proposal_revision,
                base: intent.base,
            });
        }
        let base = workspace.open_note(&path)?;
        if append && base.missing {
            return Err(error("Choose an existing note to append to."));
        }
        if !append && !base.missing {
            return Err(Error {
                kind: "collision",
                message: "The destination already exists. Choose another path or append to it."
                    .into(),
            });
        }
        if base.draft.is_some() {
            return Err(error(
                "Save or resolve the destination recovery draft before adopting.",
            ));
        }
        if has_marker(&base, id) {
            return Err(error("This destination already contains this adoption marker. Inspect the existing content before choosing a destination."));
        }
        let separator = if base.text.is_empty() {
            ""
        } else if base.text.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        let after = format!("{}{separator}{}", base.text, block(&proposal, append));
        Ok(AdoptionPlan {
            proposal_id: id.into(),
            path,
            append,
            before: base.text.clone(),
            after,
            source_warnings,
            resume: false,
            root: workspace.selected_root()?,
            proposal_revision: revision(&proposal)?,
            base,
        })
    }

    pub fn write_adoption(&self, workspace: &mut Workspace, plan: &AdoptionPlan) -> Result<Note> {
        if workspace.selected_root()? != plan.root {
            return Err(error("The selected vault changed. Preview adoption again."));
        }
        let proposal = self.proposal(&plan.proposal_id)?;
        if revision(&proposal)? != plan.proposal_revision {
            return Err(error(
                "The proposal changed. Review it and preview adoption again.",
            ));
        }
        if self.source_warnings(&proposal)? != plan.source_warnings {
            return Err(error("The source status changed. Preview again and review the retained-evidence warning before acceptance."));
        }
        let current = workspace.open_note(&plan.path)?;
        let intent = Intent {
            root: plan.root.clone(),
            path: plan.path.clone(),
            base: plan.base.clone(),
            after: plan.after.clone(),
            proposal_revision: plan.proposal_revision.clone(),
        };
        let retained = self.intent(&plan.proposal_id)?;
        if let Some(retained) = &retained {
            if retained.root != intent.root
                || retained.path != intent.path
                || retained.after != intent.after
                || retained.proposal_revision != intent.proposal_revision
            {
                return Err(error("This adoption has a different prepared review. Recover it at the original destination."));
            }
        }
        if current.revision != plan.base.revision
            || (retained.is_none() && current.draft.is_some())
            || (retained.is_some() && !compatible_draft(&current, &intent))
        {
            return Err(Error { kind: "conflict", message: "The destination changed. No note was written; the proposal stays pending. Preview adoption again.".into() });
        }
        // Freeze the reviewed proposal before touching Markdown. Edits/rejection
        // use the same write lock and cannot race preparation of this intent.
        let mut db = self.db()?;
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value: String = transaction.query_row(
            "SELECT value FROM proposals WHERE id=?1",
            [&plan.proposal_id],
            |row| row.get(0),
        )?;
        let current_proposal: Proposal = serde_json::from_str(&value).map_err(error)?;
        if current_proposal.state != "pending"
            || revision(&current_proposal)? != plan.proposal_revision
        {
            return Err(error(
                "The proposal changed. Review it and preview adoption again.",
            ));
        }
        let prepared: Option<String> = transaction
            .query_row(
                "SELECT value FROM adoptions WHERE id=?1",
                [&plan.proposal_id],
                |row| row.get(0),
            )
            .optional()?;
        let serialized = serde_json::to_string(&intent).map_err(error)?;
        if let Some(prepared) = prepared {
            if prepared != serialized {
                return Err(error(
                    "A different adoption was prepared. Recover its original destination.",
                ));
            }
        } else {
            transaction.execute(
                "INSERT INTO adoptions(id,value) VALUES(?1,?2)",
                params![plan.proposal_id, serialized],
            )?;
        }
        transaction.commit()?;
        if plan.append {
            workspace.save_note(&plan.path, &plan.after, &plan.base.revision)
        } else {
            workspace.put_draft(&plan.path, &plan.after, &plan.base)?;
            workspace.restore_deleted(&plan.path, &plan.after)
        }
    }

    fn intent(&self, id: &str) -> Result<Option<Intent>> {
        let value: Option<String> = self
            .db()?
            .query_row("SELECT value FROM adoptions WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        value
            .map(|value| serde_json::from_str(&value).map_err(error))
            .transpose()
    }

    fn finish_adoption(&self, workspace: &Workspace, id: &str) -> Result<AdoptionOutcome> {
        let intent = self
            .intent(id)?
            .ok_or_else(|| error("No prepared adoption was found."))?;
        if workspace.selected_root()? != intent.root {
            return Err(error("Open the vault used for this prepared adoption."));
        }
        let note = workspace.open_note(&intent.path)?;
        if !has_marker(&note, id) {
            return Err(error(
                "The adoption marker is missing. The proposal stays pending.",
            ));
        }
        let mut db = self.db()?;
        let transaction = db.transaction()?;
        let value: String =
            transaction.query_row("SELECT value FROM proposals WHERE id=?1", [id], |row| {
                row.get(0)
            })?;
        let mut proposal: Proposal = serde_json::from_str(&value).map_err(error)?;
        if proposal.state == "pending" {
            if revision(&proposal)? != intent.proposal_revision {
                return Err(error(
                    "The proposal changed during adoption; retained note needs review.",
                ));
            }
            proposal.state = "adopted".into();
            proposal.adoption = Some(AdoptedNote {
                root: intent.root,
                path: intent.path,
            });
            transaction.execute(
                "UPDATE proposals SET value=?2 WHERE id=?1",
                params![id, serde_json::to_string(&proposal).map_err(error)?],
            )?;
        } else if proposal.state != "adopted" {
            return Err(error(
                "The proposal was rejected during adoption; retained note needs review.",
            ));
        }
        transaction.execute("DELETE FROM adoptions WHERE id=?1", [id])?;
        transaction.commit()?;
        Ok(AdoptionOutcome { proposal, note })
    }

    pub fn apply_adoption(
        &self,
        workspace: &mut Workspace,
        plan: &AdoptionPlan,
    ) -> Result<AdoptionOutcome> {
        let proposal = self.proposal(&plan.proposal_id)?;
        if proposal.state == "adopted" {
            let adopted = proposal
                .adoption
                .as_ref()
                .ok_or_else(|| error("The adopted note location is unavailable."))?;
            if workspace.selected_root()? != adopted.root || plan.path != adopted.path {
                return Err(error(
                    "This proposal was already adopted in another destination.",
                ));
            }
            let note = workspace.open_note(&adopted.path)?;
            return Ok(AdoptionOutcome { proposal, note });
        }
        if let Some(intent) = self.intent(&plan.proposal_id)? {
            if workspace.selected_root()? == intent.root
                && has_marker(&workspace.open_note(&intent.path)?, &plan.proposal_id)
            {
                return self.finish_adoption(workspace, &plan.proposal_id);
            }
        }
        self.write_adoption(workspace, plan)?;
        self.finish_adoption(workspace, &plan.proposal_id)
    }

    pub fn reconcile_adoptions(&self, workspace: &Workspace) -> Result<()> {
        let root = workspace.selected_root()?;
        let db = self.db()?;
        let mut statement = db.prepare("SELECT id,value FROM adoptions")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let intents = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        drop(statement);
        drop(db);
        for (id, value) in intents {
            let intent: Intent = serde_json::from_str(&value).map_err(error)?;
            if root == intent.root
                && workspace
                    .open_note(&intent.path)
                    .is_ok_and(|note| has_marker(&note, &id))
            {
                self.finish_adoption(workspace, &id)?;
            }
        }
        Ok(())
    }

    pub fn release_adoption(&self, workspace: &Workspace, id: &str) -> Result<Proposal> {
        let Some(intent) = self.intent(id)? else {
            return self.proposal(id);
        };
        if workspace.selected_root()? != intent.root {
            return Err(error(
                "Open the original vault to release this prepared adoption.",
            ));
        }
        let note = workspace.open_note(&intent.path)?;
        if has_marker(&note, id) {
            return Ok(self.finish_adoption(workspace, id)?.proposal);
        }
        // Release only the intent. Disk text and any recovery draft remain
        // available for explicit owner review through the ordinary editor.
        self.db()?.execute(
            "DELETE FROM adoptions WHERE id=?1 AND value=?2",
            params![id, serde_json::to_string(&intent).map_err(error)?],
        )?;
        self.proposal(id)
    }
}
