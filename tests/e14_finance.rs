//! E14 integration tests: multi-entity ledger, BFL immutability triggers,
//! BAS 2026 / SKV 4700 VAT, SIE 4E/4I CP437 round-trip, bank idempotency,
//! household rolling 25->24 budget, and consulting/Cool Company billing.

use koherent::db::Database;
use koherent::finance::{
    NewFinBankAccount, NewFinBankTransaction, NewFinBook, NewFinInvoice, NewFinReceiptItem,
    NewFinTimeEntry, NewFinVoucher, NewFinVoucherLine, ReconcileBankTxRequest,
    budget_period_for_date,
};
use koherent::models::OrgRecord;

fn setup_db() -> (tempfile::TempDir, Database) {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::open(&tmp.path().join("koherent.db")).unwrap();
    // Seed publix client org for consulting tests
    db.upsert_org(&OrgRecord {
        id: "publix".to_string(),
        bucket: "professional".to_string(),
        kind: "client".to_string(),
        parent_org_id: Some("koherent".to_string()),
        members: vec!["pierre-emil".to_string()],
        status: "active".to_string(),
        root_dir: None,
        updated_at: "2026-01-01T00:00:00Z".to_string(),
    })
    .unwrap();
    (tmp, db)
}

#[test]
fn test_e14_bfl_immutability_vat_and_sie4_roundtrip() {
    let (_tmp, db) = setup_db();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let solveig = db.get_actor("solveig").unwrap().unwrap();

    // 1. Create Swedish AB book + Delaware Inc book + Household book
    let ab = db
        .fin_create_book(
            &pe,
            NewFinBook {
                id: Some("book-koherent-ab".to_string()),
                org_id: "koherent".to_string(),
                name: "Koherent Affärsutveckling AB".to_string(),
                entity_type: "ab".to_string(),
                org_number: "559290-3784".to_string(),
                chart_standard: "bas2026".to_string(),
                currency: "SEK".to_string(),
                initial_fiscal_year: Some(2025),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(ab.id, "book-koherent-ab");

    let merlin = db
        .fin_create_book(
            &pe,
            NewFinBook {
                id: Some("book-merlinstruction-inc".to_string()),
                org_id: "merlinstruction".to_string(),
                name: "Merlinstruction Inc".to_string(),
                entity_type: "inc".to_string(),
                chart_standard: "us_gaap".to_string(),
                currency: "USD".to_string(),
                initial_fiscal_year: Some(2026),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(merlin.currency, "USD");

    // Tenant fencing: Solveig sees Merlinstruction, NOT Koherent AB
    let solveig_books = db.fin_list_books(&solveig, None).unwrap();
    assert!(solveig_books.iter().any(|b| b.id == "book-merlinstruction-inc"));
    assert!(!solveig_books.iter().any(|b| b.id == "book-koherent-ab"));
    assert!(db.fin_get_book(&solveig, "book-koherent-ab").is_err());

    // Set opening balance: 25 000 SEK share capital (equity credit = -2_500_000) & 25 000 SEK bank (asset debit = +2_500_000)
    let fys = db.fin_list_fiscal_years(&pe, "book-koherent-ab").unwrap();
    let fy25 = &fys[0];
    db.fin_set_opening_balance(&pe, &fy25.id, "1930", 2_500_000)
        .unwrap();
    db.fin_set_opening_balance(&pe, &fy25.id, "2081", -2_500_000)
        .unwrap();

    // Unbalanced voucher cannot be posted
    let bad = db
        .fin_create_voucher(
            &pe,
            NewFinVoucher {
                book_id: "book-koherent-ab".to_string(),
                voucher_date: "2025-04-02".to_string(),
                description: "Obalanserat utkast".to_string(),
                lines: vec![
                    NewFinVoucherLine {
                        account_code: "6570".to_string(),
                        debit_minor: 10_000,
                        ..Default::default()
                    },
                    NewFinVoucherLine {
                        account_code: "1930".to_string(),
                        credit_minor: 9_000,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
    assert!(db.fin_post_voucher(&pe, &bad.id).is_err());
    db.fin_delete_draft_voucher(&pe, &bad.id).unwrap();

    // Post A1: Consulting sale 10 000 kr + 2 500 kr VAT = 12 500 kr
    let v1 = db
        .fin_create_voucher(
            &pe,
            NewFinVoucher {
                book_id: "book-koherent-ab".to_string(),
                voucher_date: "2025-04-10".to_string(),
                description: "Konsultarvode åäö".to_string(),
                auto_post: true,
                lines: vec![
                    NewFinVoucherLine {
                        account_code: "1930".to_string(),
                        debit_minor: 1_250_000,
                        ..Default::default()
                    },
                    NewFinVoucherLine {
                        account_code: "3041".to_string(),
                        credit_minor: 1_000_000,
                        ..Default::default()
                    },
                    NewFinVoucherLine {
                        account_code: "2611".to_string(),
                        credit_minor: 250_000,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(v1.status, "posted");
    assert_eq!(v1.voucher_number, Some(1));

    // Post A2: Software cost 1 000 kr + 250 kr incoming VAT = 1 250 kr
    let v2 = db
        .fin_create_voucher(
            &pe,
            NewFinVoucher {
                book_id: "book-koherent-ab".to_string(),
                voucher_date: "2025-04-15".to_string(),
                description: "Molndrift server".to_string(),
                auto_post: true,
                lines: vec![
                    NewFinVoucherLine {
                        account_code: "6540".to_string(),
                        debit_minor: 100_000,
                        ..Default::default()
                    },
                    NewFinVoucherLine {
                        account_code: "2641".to_string(),
                        debit_minor: 25_000,
                        ..Default::default()
                    },
                    NewFinVoucherLine {
                        account_code: "1930".to_string(),
                        credit_minor: 125_000,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(v2.voucher_number, Some(2));

    // BFL Immutability: deleting posted voucher fails!
    assert!(db.fin_delete_draft_voucher(&pe, &v1.id).is_err());

    // Report & SKV 4700 VAT verification
    let rep = db
        .fin_report(&pe, "book-koherent-ab", Some(&fy25.id), false)
        .unwrap();
    assert_eq!(rep.total_revenue_minor, 1_000_000);
    assert_eq!(rep.total_expenses_minor, 100_000);
    assert_eq!(rep.net_result_minor, 900_000);
    assert_eq!(rep.vat.box05_sales_se_minor, 1_000_000);
    assert_eq!(rep.vat.box10_vat_out_25_minor, 250_000);
    assert_eq!(rep.vat.box48_vat_in_minor, 25_000);
    assert_eq!(rep.vat.box49_vat_to_pay_minor, 225_000);

    // Reversal voucher A3 on v2 cancels the expense cleanly
    let rev = db
        .fin_reverse_voucher(&pe, &v2.id, Some("2025-04-16"), Some("Felkonterad"))
        .unwrap();
    assert_eq!(rev.voucher_number, Some(3));
    assert_eq!(rev.reverses_voucher_id.as_deref(), Some(v2.id.as_str()));
    let rep2 = db
        .fin_report(&pe, "book-koherent-ab", Some(&fy25.id), false)
        .unwrap();
    assert_eq!(rep2.total_expenses_minor, 0);
    assert_eq!(rep2.vat.box48_vat_in_minor, 0);

    // SIE 4E export (CP437 PC8) & round-trip import into a second book
    let sie_bytes = db
        .fin_export_sie4e_pc8(&pe, "book-koherent-ab", Some(&fy25.id), false)
        .unwrap();
    let sie_utf8 = koherent::sie::decode_sie_bytes(&sie_bytes);
    assert!(sie_utf8.contains("#FORMAT PC8"));
    assert!(sie_utf8.contains("#ORGNR 559290-3784"));
    assert!(sie_utf8.contains("Konsultarvode åäö"));
    assert!(sie_utf8.contains("#VER A 1 20250410"));

    db.fin_create_book(
        &pe,
        NewFinBook {
            id: Some("book-roundtrip".to_string()),
            org_id: "koherent".to_string(),
            name: "Roundtrip Copy".to_string(),
            entity_type: "ab".to_string(),
            chart_standard: "bas2026".to_string(),
            currency: "SEK".to_string(),
            ..Default::default()
        },
    )
    .unwrap();
    let imp = db
        .fin_import_sie4(&pe, "book-roundtrip", &sie_bytes, true)
        .unwrap();
    assert_eq!(imp.vouchers_imported, 3);
    let rep_rt = db.fin_report(&pe, "book-roundtrip", None, false).unwrap();
    assert_eq!(rep_rt.total_revenue_minor, rep2.total_revenue_minor);
    assert_eq!(rep_rt.net_result_minor, rep2.net_result_minor);

    // Period lock blocks new postings
    db.fin_lock_fiscal_year(&pe, &fy25.id).unwrap();
    assert!(
        db.fin_create_voucher(
            &pe,
            NewFinVoucher {
                book_id: "book-koherent-ab".to_string(),
                fiscal_year_id: Some(fy25.id.clone()),
                voucher_date: "2025-05-01".to_string(),
                description: "After lock".to_string(),
                lines: vec![
                    NewFinVoucherLine {
                        account_code: "6570".to_string(),
                        debit_minor: 5_000,
                        ..Default::default()
                    },
                    NewFinVoucherLine {
                        account_code: "1930".to_string(),
                        credit_minor: 5_000,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn test_e14_bank_household_and_consulting_workflows() {
    let (_tmp, db) = setup_db();
    let pe = db.get_actor("pierre-emil").unwrap().unwrap();
    let solveig = db.get_actor("solveig").unwrap().unwrap();

    // 1. Household book with rolling 25->24 budget (12 000 kr)
    db.fin_create_book(
        &pe,
        NewFinBook {
            id: Some("book-famille".to_string()),
            org_id: "famille".to_string(),
            name: "Familjens Ekonomi".to_string(),
            entity_type: "household".to_string(),
            chart_standard: "household".to_string(),
            currency: "SEK".to_string(),
            accounting_method: "household".to_string(),
            budget_cycle_day: 25,
            monthly_budget_minor: Some(1_200_000),
            initial_fiscal_year: Some(2026),
            ..Default::default()
        },
    )
    .unwrap();

    assert_eq!(budget_period_for_date("2026-10-26", 25), "2026-10-25..2026-11-24");
    assert_eq!(budget_period_for_date("2026-11-06", 25), "2026-10-25..2026-11-24");
    assert_eq!(budget_period_for_date("2026-10-23", 25), "2026-09-25..2026-10-24");

    // Solveig can add receipts & read family budget!
    db.fin_add_receipt_items(
        &solveig,
        "book-famille",
        vec![
            NewFinReceiptItem {
                receipt_date: "2026-10-26".to_string(),
                store: "Lidl Tierp".to_string(),
                category: "Épicerie".to_string(),
                product: "Mandelmjöl".to_string(),
                amount_minor: 50_000,
                is_grocery_budget: true,
                ..Default::default()
            },
            NewFinReceiptItem {
                receipt_date: "2026-10-26".to_string(),
                store: "Lidl Tierp".to_string(),
                category: "Épicerie".to_string(),
                product: "Rabatt".to_string(),
                amount_minor: -5_000,
                is_discount: true,
                is_grocery_budget: true,
                ..Default::default()
            },
            NewFinReceiptItem {
                receipt_date: "2026-11-06".to_string(),
                store: "Sellpy".to_string(),
                category: "Vêtements".to_string(),
                product: "Vinterjacka".to_string(),
                amount_minor: 80_000,
                is_grocery_budget: false,
                ..Default::default()
            },
        ],
    )
    .unwrap();

    let bud = db.fin_household_budget_report(&solveig, "book-famille").unwrap();
    assert_eq!(bud.periods.len(), 1);
    assert_eq!(bud.periods[0].grocery_total_minor, 45_000);
    assert_eq!(bud.periods[0].non_grocery_total_minor, 80_000);
    assert_eq!(bud.periods[0].remaining_minor, 1_155_000);

    // 2. Bank idempotent import & reconciliation
    let ba = db
        .fin_upsert_bank_account(
            &pe,
            NewFinBankAccount {
                id: Some("bank-famille-seb".to_string()),
                book_id: "book-famille".to_string(),
                name: "SEB Gemensamt".to_string(),
                bank_name: "SEB".to_string(),
                ledger_account_code: "1920".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    let txs = vec![NewFinBankTransaction {
        tx_date: "2026-10-26".to_string(),
        description: "LIDL TIERP".to_string(),
        amount_minor: -45_000,
        balance_minor: Some(250_000),
        suggested_account_code: "5010".to_string(),
        ..Default::default()
    }];
    let r1 = db.fin_import_bank_transactions(&pe, &ba.id, txs.clone()).unwrap();
    assert_eq!(r1.imported, 1);
    assert_eq!(r1.skipped_duplicates, 0);
    let r2 = db.fin_import_bank_transactions(&pe, &ba.id, txs).unwrap();
    assert_eq!(r2.imported, 0);
    assert_eq!(r2.skipped_duplicates, 1);

    let list = db
        .fin_list_bank_transactions(&pe, "book-famille", Some("unmatched"), None, 50)
        .unwrap();
    assert_eq!(list.len(), 1);
    let rec = db
        .fin_reconcile_bank_tx(
            &pe,
            &list[0].id,
            ReconcileBankTxRequest {
                voucher_id: None,
                contra_account_code: Some("5010".to_string()),
                vat_account_code: None,
                vat_minor: None,
                description: None,
                auto_post: true,
                invoice_id: None,
            },
        )
        .unwrap();
    assert_eq!(rec.status, "reconciled");
    assert!(rec.voucher_id.is_some());

    // 3. Consulting time & Cool Company invoicing
    db.fin_create_book(
        &pe,
        NewFinBook {
            id: Some("book-konsult".to_string()),
            org_id: "koherent".to_string(),
            name: "Koherent Konsult & Cool Company".to_string(),
            entity_type: "consulting".to_string(),
            chart_standard: "consulting".to_string(),
            currency: "SEK".to_string(),
            initial_fiscal_year: Some(2026),
            ..Default::default()
        },
    )
    .unwrap();
    let te = db
        .fin_log_time(
            &pe,
            NewFinTimeEntry {
                book_id: "book-konsult".to_string(),
                org_id: Some("publix".to_string()),
                work_date: "2026-12-01".to_string(),
                hours: 4.0,
                hourly_rate_minor: 85_000,
                billable: true,
                description: "PubliX pressmeddelande & webbplats".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(te.amount_minor, 340_000);

    let s_before = db.fin_consulting_summary(&pe, "book-konsult").unwrap();
    assert_eq!(s_before.total_unbilled_minor, 340_000);

    let inv = db
        .fin_create_invoice(
            &pe,
            NewFinInvoice {
                book_id: "book-konsult".to_string(),
                org_id: Some("publix".to_string()),
                channel: "cool_company".to_string(),
                invoice_number: "N999001".to_string(),
                counterparty_name: "PubliX Group AB".to_string(),
                issue_date: "2026-12-17".to_string(),
                hours_billed: Some(4.0),
                net_minor: 340_000,
                vat_minor: 85_000,
                net_payout_minor: Some(170_000),
                status: "paid".to_string(),
                time_entry_ids: vec![te.id.clone()],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(inv.gross_minor, 425_000);

    let s_after = db.fin_consulting_summary(&pe, "book-konsult").unwrap();
    assert_eq!(s_after.total_unbilled_minor, 0);
    assert_eq!(s_after.total_paid_net_minor, 340_000);
    assert_eq!(s_after.total_net_payout_minor, 170_000);
}
