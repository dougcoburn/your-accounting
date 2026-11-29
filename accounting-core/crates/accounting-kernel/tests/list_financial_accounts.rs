//! `list_financial_accounts` and `ledger_accounts_for_financial_account`. Synthetic values only.

use accounting_kernel::v2::{
    AccountType, FinancialKind, FixedClock, Kernel, LedgerKind, NewEntity, NewFinancialAccount,
    NewLedgerAccount, ReferenceKind, SequenceIds, TrackingMode,
};

fn kernel(name: &str) -> (Kernel, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!(
        "ya-list-{name}-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let kernel = Kernel::open(
        &path,
        Box::new(FixedClock {
            timestamp: "2026-01-02T03:04:05Z".to_string(),
        }),
        Box::new(SequenceIds::new()),
        "test",
    )
    .expect("open");
    (kernel, path)
}

fn account(name: &str, kind: FinancialKind, last4: Option<&str>) -> NewFinancialAccount {
    NewFinancialAccount {
        id: None,
        name: name.to_string(),
        kind,
        currency: "USD".to_string(),
        tracking_mode: TrackingMode::Transparent,
        institution: Some("Example Bank".to_string()),
        last4: last4.map(str::to_string),
    }
}

#[test]
fn empty_database_lists_no_accounts() {
    let (kernel, path) = kernel("empty");
    assert!(kernel.list_financial_accounts().expect("list").is_empty());
    drop(kernel);
    let _ = std::fs::remove_file(path);
}

#[test]
fn lists_every_account_in_creation_order_with_current_names() {
    let (mut kernel, path) = kernel("order");
    let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
    tx.create_entity(NewEntity {
        id: None,
        party_id: None,
        name: "Example Household".to_string(),
    })
    .expect("entity");
    let checking = tx
        .create_financial_account(account(
            "Example Checking",
            FinancialKind::Checking,
            Some("1234"),
        ))
        .expect("checking");
    let card = tx
        .create_financial_account(account("Example Card", FinancialKind::CreditCard, None))
        .expect("card");
    let ledger = tx
        .create_ledger_account(NewLedgerAccount {
            id: None,
            financial_account_id: Some(checking.clone()),
            account_type: AccountType::Asset,
            kind: LedgerKind::Cash,
            parent_id: None,
            name: "Example Checking".to_string(),
        })
        .expect("ledger");
    let seq = tx.commit().expect("commit").seq;

    let mut tx = kernel.begin_transaction(Some(seq)).expect("begin");
    tx.rename(
        ReferenceKind::FinancialAccount,
        &card,
        "Example Rewards Card",
    )
    .expect("rename");
    tx.commit().expect("commit");

    let rows = kernel.list_financial_accounts().expect("list");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, checking);
    assert_eq!(rows[0].kind, "checking");
    assert_eq!(rows[0].currency, "USD");
    assert_eq!(rows[0].tracking_mode, "transparent");
    assert_eq!(rows[0].institution.as_deref(), Some("Example Bank"));
    assert_eq!(rows[0].last4.as_deref(), Some("1234"));
    assert_eq!(rows[1].id, card);
    assert_eq!(rows[1].name, "Example Rewards Card");
    assert_eq!(rows[1].last4, None);

    let backing = kernel
        .ledger_accounts_for_financial_account(&checking)
        .expect("ledger rows");
    assert_eq!(backing.len(), 1);
    assert_eq!(backing[0].id, ledger);
    assert_eq!(backing[0].kind, "cash");
    assert!(kernel
        .ledger_accounts_for_financial_account(&card)
        .expect("none")
        .is_empty());
    let single = kernel
        .financial_account(&checking)
        .expect("read")
        .expect("row");
    assert_eq!(single.institution.as_deref(), Some("Example Bank"));
    drop(kernel);
    let _ = std::fs::remove_file(path);
}
