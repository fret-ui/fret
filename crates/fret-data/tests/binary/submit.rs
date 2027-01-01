use fret_core::{ChangeSource, EventKind, NodeId, TransactionId, UiAction, UiTree};
use fret_data::{
    DataStore, PathId, PathPrivacy, UiValue,
    patch::{
        BundleHostBindings, CompiledBundleOptions, MountOptions, SubmitGrant, SubmitReceipt,
        SubmitReceiptError,
    },
    runtime::MountedBundle,
};

use super::module;

const IMAGE: &[u8] = include_bytes!("fixtures/submit.fretb");

struct Form {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    editor: NodeId,
    submit: NodeId,
    path: PathId,
}

impl Form {
    fn new() -> Self {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let path = store.path("draft");
        assert!(store.set(path, "first".into()));
        assert!(store.set_privacy(path, PathPrivacy::Secret));
        let mount = module(
            IMAGE,
            CompiledBundleOptions::default().with(|config| {
                config.bindings = BundleHostBindings::default().with(|options| {
                    options.externs = vec!["draft".into()];
                    options.actions = vec!["save".into()];
                })
            }),
        )
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
        let editor = mount.named_node("editor").unwrap();
        let submit = mount.named_node("submit").unwrap();
        Self {
            tree,
            store,
            mount,
            editor,
            submit,
            path,
        }
    }

    fn grant(&mut self) -> SubmitGrant {
        self.mount
            .grant_editor_submit(
                &self.tree,
                &mut self.store,
                (self.submit, EventKind::Click),
                (self.editor, self.path),
                "recipient",
            )
            .unwrap()
    }

    fn issue(&mut self, grant: &mut SubmitGrant) -> (TransactionId, SubmitReceipt) {
        assert!(
            self.tree
                .trigger(self.submit, &EventKind::Click, ChangeSource::Programmatic)
        );
        let batch = self
            .store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap();
        let [
            UiAction::Trigger {
                tx, payload: None, ..
            },
        ]: [UiAction; 1] = batch.into_actions().collect::<Vec<_>>().try_into().unwrap()
        else {
            panic!("expected one submit trigger");
        };
        let receipt = grant
            .issue(&self.mount, &self.tree, &mut self.store, tx)
            .unwrap();
        (tx, receipt)
    }

    fn consume(
        &self,
        grant: &SubmitGrant,
        receipt: &mut SubmitReceipt,
        recipient: &str,
        tx: TransactionId,
    ) -> Result<&UiValue, SubmitReceiptError> {
        grant.consume(receipt, &self.mount, &self.tree, &self.store, recipient, tx)
    }
}

#[test]
fn editor_grant_rejects_a_secret_path_with_different_content() {
    let mut form = Form::new();
    assert!(form.store.set(form.path, "unrelated value".into()));
    assert!(matches!(
        form.mount.grant_editor_submit(
            &form.tree,
            &mut form.store,
            (form.submit, EventKind::Click),
            (form.editor, form.path),
            "recipient",
        ),
        Err(SubmitReceiptError::Expired)
    ));
}

#[test]
fn receipt_expires_on_editor_recycle_or_draft_only_change() {
    for recycle in [false, true] {
        let mut form = Form::new();
        let mut grant = form.grant();
        let (tx, mut receipt) = form.issue(&mut grant);
        let before = grant.editor_provenance().unwrap();
        assert_eq!(receipt.editor_provenance(), Some(before));
        let submit = form.tree.occupant_id(form.submit).unwrap();
        if recycle {
            form.tree.retire_occupant(form.editor).unwrap();
            assert!(!before.editor().is_live_in(&form.tree));
        } else {
            form.tree
                .node_mut(form.editor)
                .unwrap()
                .set_text("second")
                .unwrap();
            assert!(before.editor().is_live_in(&form.tree));
            assert_ne!(
                form.tree.text_edit(form.editor).unwrap().content_revision(),
                before.draft_revision()
            );
        }
        assert!(submit.is_live_in(&form.tree));
        assert_eq!(form.store.revision(form.path), Some(before.path_revision()));
        assert_eq!(
            form.consume(&grant, &mut receipt, "recipient", tx),
            Err(SubmitReceiptError::Expired)
        );
    }
}

#[test]
fn editor_receipt_authenticates_recipient_and_is_single_use() {
    let mut form = Form::new();
    let mut grant = form.grant();
    let (tx, mut receipt) = form.issue(&mut grant);
    assert_eq!(
        form.consume(&grant, &mut receipt, "another", tx),
        Err(SubmitReceiptError::Mismatch)
    );
    assert_eq!(
        form.consume(&grant, &mut receipt, "recipient", tx),
        Err(SubmitReceiptError::Used)
    );
    let (tx, mut receipt) = form.issue(&mut grant);
    assert_eq!(
        form.consume(&grant, &mut receipt, "recipient", tx),
        Ok(&"first".into())
    );
    assert_eq!(
        form.consume(&grant, &mut receipt, "recipient", tx),
        Err(SubmitReceiptError::Used)
    );
}

#[test]
fn derived_secret_attributes_require_current_mount_owned_grants() {
    let mut form = Form::new();
    let slot = form.mount.host_slot("attachment").unwrap();
    let nested = module(IMAGE, Default::default())
        .mount(
            &mut form.tree,
            &mut form.store,
            "Nested",
            MountOptions::default(),
        )
        .unwrap();
    form.tree.append_child(slot, nested.root()).unwrap();
    assert!(
        form.mount
            .owned_subtree(&form.tree, form.mount.root())
            .any(|node| node == slot)
    );
    assert!(!form.mount.owns_live_node(&form.tree, nested.root()));
    let field = (form.editor, form.path);
    assert!(
        form.mount
            .authorize_secret_field_attr(
                &form.tree,
                &form.store,
                field,
                nested.root(),
                "data-filled"
            )
            .is_none()
    );
    let grant = form
        .mount
        .authorize_secret_field_attr(&form.tree, &form.store, field, form.submit, "data-filled")
        .unwrap();
    let allowed = |form: &Form, attribute, grant| {
        form.store.allows_derived_field_attr(
            &form.tree,
            (form.editor, Some(form.path)),
            form.submit,
            attribute,
            grant,
        )
    };
    assert!(!allowed(&form, "data-filled", None));
    assert!(allowed(&form, "data-filled", Some(&grant)));
    assert!(!allowed(&form, "data-dirty", Some(&grant)));
    form.tree.retire_occupant(form.editor).unwrap();
    assert!(!allowed(&form, "data-filled", Some(&grant)));
}
