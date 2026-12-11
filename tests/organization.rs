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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_organizations_details_are_kept_or_the_setting_that_cant_be_one_is_named() {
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
            let brand = |details: serde_json::Value| {
                let owner = owner.user_id();
                async move {
                    let settings = json!({ "invoices": details });
                    create!(Organization { name: "Nordlicht Media", owner_id: owner, settings }).await.unwrap()
                }
            };
            let sell = |seller: &Organization| {
                Invoice::make().seller(seller).buyer(Party::new("Customer")).line(Line::new("Plan", eur("10.00")))
            };

            // One street line as text, as every other detail is, is kept as the list of one...
            let nordlicht = brand(json!({ "address": "Torstraße 9", "city": "Berlin", "country": "de", "tax_id": "DE987654321" })).await;
            let invoice = sell(&nordlicht).issue().await.unwrap();
            assert_eq!(invoice.seller.address, ["Torstraße 9"]);
            assert_eq!(
                (invoice.seller.city.as_deref(), invoice.seller.country.as_deref(), invoice.seller.tax_id.as_deref()),
                (Some("Berlin"), Some("DE"), Some("DE987654321"))
            );

            // ...and any other shape is refused, naming the setting, before a number is taken...
            for (details, setting, says) in [
                (json!({ "address": 9 }), "settings.invoices.address", "give a street line, or a list of them, as text"),
                (json!({ "address": ["Torstraße 9", 2] }), "settings.invoices.address", "give a street line"),
                (json!({ "postcode": 10115 }), "settings.invoices.postcode", "is 10115: give it as text"),
                (json!({ "adress": "Torstraße 9" }), "settings.invoices.adress", "isn't a detail an invoice shows"),
                (json!({ "country": "Germany" }), "settings.invoices.country", "give the country's ISO 3166 code"),
                (json!("Torstraße 9, Berlin"), "settings.invoices", "give an object"),
            ] {
                let organization = brand(details).await;
                for refused in [sell(&organization).save().await.unwrap_err(), sell(&organization).issue().await.unwrap_err()] {
                    assert!(refused.is_config(), "{refused}");
                    let message = refused.to_string();
                    assert!(message.starts_with(setting) && message.contains("Nordlicht Media") && message.contains(says), "{message}");
                }
            }
            laravel_invoices::testing::assert_issued_times(1).await;
            assert_eq!(Invoice::query().count().await.unwrap(), 1, "nothing was saved for the refused ones");
        })
        .await;
}
