//! Friends, groups and chat for Anchor Watch.
//!
//! - [`identity`]: each node's keys, its ID (a hash of them), and messages sealed for one
//!   friend (ECDH, then AES-GCM).
//! - [`social`]: friends, friend requests, blocked people, groups with their text and
//!   voice channels, and invite links. Groups merge member by member, field by field.
//! - [`chat`]: signed messages (text, polls, votes, files, voice memos, LLM answers) held
//!   while the app runs and saved only for chats the user keeps.
//!
//! The crypto is the system's own (`crypto`): CNG and DPAPI on Windows, the Security
//! framework and the Keychain on a Mac.

#[cfg(any(windows, target_os = "macos"))]
pub mod chat;
#[cfg(any(windows, target_os = "macos"))]
pub mod crypto;
#[cfg(any(windows, target_os = "macos"))]
pub mod friendcode;
pub mod group;
pub mod identity;
#[cfg(any(windows, target_os = "macos"))]
pub mod social;

#[cfg(all(test, any(windows, target_os = "macos")))]
mod fuzz_tests;
