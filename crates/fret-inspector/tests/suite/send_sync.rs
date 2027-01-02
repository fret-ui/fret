use fret_inspector::{
    ColorPickerSession, DocumentEdit, EditReceipt, InspectorController, InspectorSession,
    InspectorView,
    asset::{AssetCatalog, AssetPicker},
    color::{ColorPicker, ColorPickerController},
};

#[test]
fn retained_runtime_types_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<InspectorController>();
    assert_send_sync::<InspectorSession>();
    assert_send_sync::<ColorPicker>();
    assert_send_sync::<ColorPickerController>();
    assert_send_sync::<ColorPickerSession>();
    assert_send_sync::<AssetCatalog>();
    assert_send_sync::<AssetPicker>();
    assert_send_sync::<DocumentEdit>();
    assert_send_sync::<EditReceipt>();
    assert_send_sync::<InspectorView>();
}
