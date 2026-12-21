//! Private domain boundary. Financial behavior is implemented by its owning tickets.

pub mod catalog;
pub mod evidence;
pub mod replay;
pub use replay::ReplayEngine;

pub mod recognition;

pub mod segments;

pub mod policy;

pub mod agent_access;

pub mod dataset;

mod recognition_replay;

pub mod audit_trail;

pub mod expiry;

pub mod associations;

pub mod relationship_evidence;

mod association_admission;

mod association_duplicates;

mod association_refunds;
pub mod refunds;

pub mod relationship_parse;

mod activity_predicate;

mod aggregation;
pub mod correction;
mod dependencies;
pub mod dependents;
pub mod directory;
pub mod history;
pub mod holdings;
pub mod import_formats;
pub mod paging;
pub mod planning;
pub mod position;
pub mod reconciliation;
pub mod reports;
pub mod review;
pub mod unadopted;

pub mod investments;

pub mod fx;
pub mod manual;

pub mod loans;
pub mod matches;

pub mod organization;
pub mod proposals;
pub mod rules;
pub mod suggestion_inputs;
