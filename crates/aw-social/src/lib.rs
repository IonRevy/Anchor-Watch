//! Friends, groups and chat for Anchor Watch.
//!
//! - [`identity`]: each node's keys, its ID (a hash of them), and messages sealed for one
//!   friend (ECDH, then AES-GCM).
//! - [`social`]: friends, friend requests, blocked people, groups with their text and
//!   voice channels, and invite links. Groups merge member by member, field by field.
//! - [`chat`]: signed messages (text, polls, votes, files, voice memos, LLM answers) held
//!   while the app runs and saved only for chats the user keeps.
//!
//! The crypto is Windows' own (`crypto`, CNG and DPAPI).

#[cfg(windows)]
pub mod chat;
#[cfg(windows)]
pub mod crypto;
#[cfg(windows)]
pub mod friendcode;
pub mod group;
pub mod identity;
#[cfg(windows)]
pub mod social;

#[cfg(all(test, windows))]
mod fuzz_tests;
