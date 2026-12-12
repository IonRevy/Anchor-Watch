//! Friends, groups and chat for Anchor Watch.
//!
//! - [`identity`]: each node's keys, its ID (a hash of them), and messages sealed for one
//!   friend (ECDH, then AES-GCM).
//! - [`social`]: friends, friend requests, blocked people, groups with their text and
//!   voice channels, and invite links. A group is a log of signed changes, played in order.
//! - [`chat`]: signed messages (text, polls, votes, files, voice memos, LLM answers) held
//!   while the app runs and saved only for chats the user keeps.
//!
//! The crypto is Windows' own (`crypto`, CNG and DPAPI).

pub mod chat;
pub mod crypto;
pub mod friendcode;
pub mod group;
pub mod identity;
pub mod social;

#[cfg(test)]
mod fuzz_tests;
