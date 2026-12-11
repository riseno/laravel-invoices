//! laravel-organization's organizations as sellers (the `organization` feature).

#![cfg(feature = "organization")]

mod common;

use common::eur;
use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::{create, model};
use laravel::time::Timestamp;
use laravel_invoices::prelude::*;
use laravel_organization::{HasOrganizations, Organization, OrganizationServiceProvider};
use serde_json::json;

#[model]
#[derive(Authenticatable)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub email_verified_at: Option<Timestamp>,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl HasOrganizations for Account {}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_organization_sells_under_its_details_and_numbers_its_own_invoices() {
    let cluster = common::cluster_with(1, |builder, _| {
        builder.with_providers(|providers| {
            providers.add(OrganizationServiceProvider::<Account>::new());
        })
    })
    .await;
    cluster.travel_to("2026-12-11T09:30:00Z");
    cluster
        .on(0, async || {
            let owner = create!(Account { name: "Dana", email: "dana@example.com", password: "secret" }).await.unwrap();
            let settings = json!({ "invoices": { "address": ["1 Main Street"], "city": "Dublin", "country": "IE", "tax_id": "IE1234567T" } });
            let acme = create!(Organization { name: "Acme", owner_id: owner.user_id(), settings }).await.unwrap();
            let globex = create!(Organization { name: "Globex", owner_id: owner.user_id() }).await.unwrap();
            let sell = |seller: &Organization| {
                Invoice::make().seller(seller).buyer(Party::new("Customer")).line(Line::new("Plan", eur("10.00"))).issue()
            };
            let first = sell(&acme).await.unwrap();
            assert_eq!((first.seller.name.as_str(), first.seller.tax_id.as_deref(), first.organization_id), ("Acme", Some("IE1234567T"), Some(acme.id)));
            assert_eq!(first.seller.address, ["1 Main Street"]);
            assert_eq!(sell(&acme).await.unwrap().number.as_deref(), Some("INV-2026-00002"));
            let theirs = sell(&globex).await.unwrap();
            assert_eq!((theirs.seller.name.as_str(), theirs.number.as_deref()), ("Globex", Some("INV-2026-00001")));
            assert_eq!(theirs.pdf_path.as_deref(), None, "kept after the commit, so the model returned has none yet");
            let kept = Invoice::find_or_fail(theirs.id).await.unwrap();
            assert_eq!(kept.pdf_path, Some(format!("invoices/{}/INV-2026-00001.pdf", globex.id)));
        })
        .await;
}
