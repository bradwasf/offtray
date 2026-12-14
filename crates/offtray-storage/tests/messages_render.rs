//! Messages recorded as too expensive to display (security review F-10).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{T0, at, labels_account, msg, open_test_store};
use offtray_contracts::MessageId;
use offtray_storage::repos::messages::{RenderBlock, RenderStage, UpsertOptions};

#[tokio::test]
async fn a_render_block_is_recorded_per_message_and_removed_with_it() {
    let t = open_test_store().await;
    let (account, id) = t
        .w(|tx| {
            let a = labels_account(tx, "alpha");
            let r = tx
                .messages()
                .upsert(
                    &a,
                    &msg("A1").mailboxes(&["INBOX"]).build(),
                    &UpsertOptions::default(),
                )
                .unwrap();
            Ok((a, r.message_id))
        })
        .await;
    let i = id.clone();
    let before = t.r(move |rx| rx.messages().render_block(&i)).await;
    assert_eq!(before, None);
    let i = id.clone();
    assert!(
        t.w(move |tx| tx.messages().set_render_block(&i, 1, RenderStage::Parse))
            .await
    );
    let i = id.clone();
    assert_eq!(
        t.r(move |rx| rx.messages().render_block(&i)).await,
        Some(RenderBlock {
            sanitizer_version: 1,
            stage: RenderStage::Parse,
            recorded_at: at(T0),
        })
    );
    // A newer sanitizer version replaces the record, and recording again
    // restarts it at the store's clock (review note I-12).
    t.clock.advance(60_000);
    let i = id.clone();
    assert!(
        t.w(move |tx| tx.messages().set_render_block(&i, 2, RenderStage::Sanitize))
            .await
    );
    let i = id.clone();
    assert_eq!(
        t.r(move |rx| rx.messages().render_block(&i)).await,
        Some(RenderBlock {
            sanitizer_version: 2,
            stage: RenderStage::Sanitize,
            recorded_at: at(T0 + 60_000),
        })
    );
    // Clearing removes it; clearing again finds nothing.
    let i = id.clone();
    assert!(t.w(move |tx| tx.messages().clear_render_block(&i)).await);
    let i = id.clone();
    assert_eq!(t.r(move |rx| rx.messages().render_block(&i)).await, None);
    let i = id.clone();
    assert!(!t.w(move |tx| tx.messages().clear_render_block(&i)).await);
    let i = id.clone();
    assert!(
        t.w(move |tx| tx.messages().set_render_block(&i, 2, RenderStage::Sanitize))
            .await
    );
    // Unknown messages are refused; removing the account removes the record.
    let missing = MessageId::new("missing").unwrap();
    assert!(
        !t.w(move |tx| tx
            .messages()
            .set_render_block(&missing, 1, RenderStage::Sanitize))
            .await
    );
    t.w(move |tx| tx.accounts().delete(&account)).await;
    let i = id.clone();
    assert_eq!(t.r(move |rx| rx.messages().render_block(&i)).await, None);
}
