/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] Separate cookie jars, caches and site storage within one Servo.

use std::path::PathBuf;
use std::sync::Arc;

use cookie::Cookie;
use embedder_traits::GenericEmbedderProxy;
use net::embedder::NetToEmbedderMsg;
use net::protocols::ProtocolRegistry;
use net::resource_thread::new_core_resource_thread;
use net_traits::{CookieSource, CoreResourceMsg, ResourceThreads};
use profile::mem::Profiler;
use profile_traits::time::ProfilerChan as TimeProfilerChan;
use servo_base::generic_channel::{self, GenericSend, GenericSender};
use storage::new_storage_threads;
use storage_traits::StorageThreads;
use storage_traits::cache_storage::CacheStorageThreadMessage;
use storage_traits::client_storage::ClientStorageThreadMessage;
use storage_traits::indexeddb::{IndexedDBThreadMsg, SyncOperation};
use storage_traits::webstorage_thread::WebStorageThreadMsg;
use url::Url;

/// Cookies, HTTP cache, HTTP authentication and site storage that are shared by the
/// `WebView`s given this partition and nobody else.
#[derive(Clone)]
pub struct StoragePartition {
    pub(crate) resources: ResourceThreads,
    pub(crate) storage: StorageThreads,
    /// Shared by the clones of one partition and by nothing else.
    identity: Arc<()>,
}

/// What it takes to start the threads behind another partition.
pub(crate) struct PartitionFactory {
    pub(crate) time_profiler: TimeProfilerChan,
    pub(crate) net_proxy: GenericEmbedderProxy<NetToEmbedderMsg>,
    pub(crate) protocols: Arc<ProtocolRegistry>,
}

impl PartitionFactory {
    pub(crate) fn create(&self, directory: Option<PathBuf>) -> StoragePartition {
        // Reporters are known by name, so partitions cannot share a profiler.
        let mem_profiler = Profiler::create();
        let (core, _) = new_core_resource_thread(
            None,
            self.time_profiler.clone(),
            mem_profiler.clone(),
            self.net_proxy.clone(),
            directory.clone(),
            Default::default(),
            false,
            self.protocols.clone(),
        );
        let (unused, storage) = new_storage_threads(mem_profiler, directory, false);
        exit_storage(&unused);
        StoragePartition {
            resources: ResourceThreads::new(core),
            storage,
            identity: Arc::new(()),
        }
    }
}

/// Every thread is told to stop, because each one keeps files open until it does.
fn exit_storage(storage: &StorageThreads) {
    fn exit<Message>(storage: &StorageThreads, message: fn(GenericSender<()>) -> Message)
    where
        Message: serde::Serialize + for<'de> serde::Deserialize<'de>,
        StorageThreads: GenericSend<Message>,
    {
        if let Some((sender, receiver)) = generic_channel::channel() &&
            GenericSend::send(storage, message(sender)).is_ok()
        {
            let _ = receiver.recv();
        }
    }
    exit(storage, |sender| IndexedDBThreadMsg::Sync(SyncOperation::Exit(sender)));
    exit(storage, CacheStorageThreadMessage::Exit);
    exit(storage, ClientStorageThreadMessage::Exit);
    exit(storage, WebStorageThreadMsg::Exit);
}

impl StoragePartition {
    /// The cookies that a request for `url` would carry.
    pub fn cookies_for_url(&self, url: Url) -> Vec<Cookie<'static>> {
        self.resources
            .cookies_for_url(url.into(), CookieSource::HTTP)
    }

    /// Delete every cookie in this partition.
    pub fn clear_cookies(&self) {
        self.resources.clear_cookies();
    }

    /// Start writing cookies to the partition's directory, if it has one.
    pub fn flush(&self) {
        if let Some((sender, _)) = generic_channel::channel() {
            self.resources.store_cache_to_disk(sender);
        }
    }

    pub(crate) fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }

    /// Write everything to disk and stop. Waits for both.
    pub(crate) fn exit(&self) {
        if let Some((sender, receiver)) = generic_channel::oneshot() &&
            self.resources.send(CoreResourceMsg::Exit(sender)).is_ok()
        {
            let _ = receiver.recv();
        }
        exit_storage(&self.storage);
    }
}
