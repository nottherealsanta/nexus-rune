use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredChunk {
    pub recording: String,
    pub seq: u64,
    pub start: u64,
    pub samples: u64,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Recovery {
    pub recording: String,
    pub generation: Option<u64>,
    pub client_id: String,
    pub recovery_token: String,
    pub final_sample_count: Option<u64>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Recovery {
    pub fn has_unreported_loss(&self) -> bool {
        ["captureLostSamples", "discardedSamples", "discardedLossSamples"].iter()
            .any(|key| self.extra.get(*key).and_then(serde_json::Value::as_u64).unwrap_or(0) > 0)
            || self.extra.get("losses").and_then(serde_json::Value::as_array).is_some_and(|losses| !losses.is_empty())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingStart {
    pub key: String,
    pub recovery: String,
    pub client_id: String,
    pub title: Option<String>,
    pub created_at: u64,
    pub state: String,
    pub recording_id: Option<String>,
}

pub trait SpoolStore {
    async fn put_chunk(&self, chunk: &StoredChunk) -> Result<(), String>;
    async fn chunks(&self, recording: &str) -> Result<Vec<StoredChunk>, String>;
    async fn delete_chunk(&self, recording: &str, seq: u64) -> Result<(), String>;
    async fn put_recovery(&self, recovery: &Recovery) -> Result<(), String>;
    async fn recoveries(&self) -> Result<Vec<Recovery>, String>;
    async fn delete_recovery(&self, recording: &str) -> Result<(), String>;
    async fn put_start(&self, start: &PendingStart) -> Result<(), String>;
    async fn starts(&self) -> Result<Vec<PendingStart>, String>;
    async fn delete_start(&self, key: &str) -> Result<(), String>;
}

#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore {
    chunks: std::cell::RefCell<std::collections::BTreeMap<(String, u64), StoredChunk>>,
    recovery: std::cell::RefCell<std::collections::BTreeMap<String, Recovery>>,
    starts: std::cell::RefCell<std::collections::BTreeMap<String, PendingStart>>,
}

#[cfg(test)]
impl SpoolStore for MemoryStore {
    async fn put_chunk(&self, c: &StoredChunk) -> Result<(), String> { self.chunks.borrow_mut().insert((c.recording.clone(), c.seq), c.clone()); Ok(()) }
    async fn chunks(&self, id: &str) -> Result<Vec<StoredChunk>, String> { Ok(self.chunks.borrow().values().filter(|c| c.recording == id).cloned().collect()) }
    async fn delete_chunk(&self, id: &str, seq: u64) -> Result<(), String> { self.chunks.borrow_mut().remove(&(id.into(), seq)); Ok(()) }
    async fn put_recovery(&self, r: &Recovery) -> Result<(), String> { self.recovery.borrow_mut().insert(r.recording.clone(), r.clone()); Ok(()) }
    async fn recoveries(&self) -> Result<Vec<Recovery>, String> { Ok(self.recovery.borrow().values().cloned().collect()) }
    async fn delete_recovery(&self, id: &str) -> Result<(), String> { self.recovery.borrow_mut().remove(id); Ok(()) }
    async fn put_start(&self, p: &PendingStart) -> Result<(), String> { self.starts.borrow_mut().insert(p.key.clone(), p.clone()); Ok(()) }
    async fn starts(&self) -> Result<Vec<PendingStart>, String> { Ok(self.starts.borrow().values().cloned().collect()) }
    async fn delete_start(&self, key: &str) -> Result<(), String> { self.starts.borrow_mut().remove(key); Ok(()) }
}

#[cfg(target_arch = "wasm32")]
mod indexed {
    use super::*;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = r#"
let dbPromise;
function db() {
  if (!dbPromise) dbPromise = new Promise((resolve, reject) => {
    const r = indexedDB.open('nexus-recorder-spool', 3);
    r.onupgradeneeded = () => {
      const d = r.result;
      if (!d.objectStoreNames.contains('chunks')) d.createObjectStore('chunks', {keyPath:['recording','seq']});
      if (!d.objectStoreNames.contains('recovery')) d.createObjectStore('recovery', {keyPath:'recording'});
      if (!d.objectStoreNames.contains('starts')) d.createObjectStore('starts', {keyPath:'key'});
    };
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error);
    r.onblocked = () => reject(new Error('Recorder database upgrade blocked by another tab'));
  }).catch(e => { dbPromise = undefined; throw e; });
  return dbPromise;
}
export async function recorderStore(store, op, payload) {
  const d = await db();
  const value = JSON.parse(payload);
  return await new Promise((resolve, reject) => {
    const tx = d.transaction(store, op === 'list' ? 'readonly' : 'readwrite');
    const s = tx.objectStore(store);
    let request;
    if (op === 'put') {
      if (store === 'chunks') value.bytes = new Uint8Array(value.bytes).buffer;
      request = s.put(value);
    } else if (op === 'delete') request = s.delete(value);
    else if (store === 'chunks') request = s.getAll(IDBKeyRange.bound([value, 0], [value, Number.MAX_SAFE_INTEGER]));
    else request = s.getAll();
    tx.oncomplete = () => {
      const result = op === 'list' ? request.result : null;
      if (store === 'chunks' && result) for (const c of result) c.bytes = Array.from(new Uint8Array(c.bytes));
      resolve(JSON.stringify(result));
    };
    tx.onerror = () => reject(tx.error || request.error || new Error('Recorder storage failed'));
    tx.onabort = () => reject(tx.error || new Error('Recorder storage transaction aborted'));
  });
}
const held = new Map();
export async function recorderLock(name) {
  if (!navigator.locks?.request) throw new Error('Web Locks are unavailable; recorder storage cannot be protected across tabs');
  if (held.has(name)) return true;
  return await new Promise((resolve, reject) => {
    navigator.locks.request(name, {ifAvailable:true}, async lock => {
      if (!lock) { resolve(false); return; }
      await new Promise(release => { held.set(name, release); resolve(true); });
    }).catch(reject);
  });
}
export function recorderUnlock(name) {
  const release = held.get(name);
  if (release) { held.delete(name); release(); }
}
"#)]
    extern "C" {
        #[wasm_bindgen(catch, js_name = recorderStore)]
        async fn store(store: &str, op: &str, payload: &str) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(catch, js_name = recorderLock)]
        pub async fn lock(name: &str) -> Result<bool, JsValue>;
        #[wasm_bindgen(js_name = recorderUnlock)]
        pub fn unlock(name: &str);
    }
    pub struct IndexedDbStore;
    async fn call<T: Serialize, R: for<'de> Deserialize<'de>>(name: &str, op: &str, value: &T) -> Result<R, String> {
        let payload = serde_json::to_string(value).map_err(|e| e.to_string())?;
        let result = store(name, op, &payload).await.map_err(|e| format!("{e:?}"))?;
        serde_json::from_str(&result.as_string().ok_or("Invalid IndexedDB response")?).map_err(|e| e.to_string())
    }
    impl SpoolStore for IndexedDbStore {
        async fn put_chunk(&self, c: &StoredChunk) -> Result<(), String> { call("chunks", "put", c).await }
        async fn chunks(&self, id: &str) -> Result<Vec<StoredChunk>, String> {
            let mut all: Vec<StoredChunk> = call("chunks", "list", &id).await?;
            all.retain(|c| c.recording == id); all.sort_by_key(|c| c.seq); Ok(all)
        }
        async fn delete_chunk(&self, id: &str, seq: u64) -> Result<(), String> { call("chunks", "delete", &(id, seq)).await }
        async fn put_recovery(&self, r: &Recovery) -> Result<(), String> { call("recovery", "put", r).await }
        async fn recoveries(&self) -> Result<Vec<Recovery>, String> { call("recovery", "list", &()).await }
        async fn delete_recovery(&self, id: &str) -> Result<(), String> { call("recovery", "delete", &id).await }
        async fn put_start(&self, p: &PendingStart) -> Result<(), String> { call("starts", "put", p).await }
        async fn starts(&self) -> Result<Vec<PendingStart>, String> { call("starts", "list", &()).await }
        async fn delete_start(&self, key: &str) -> Result<(), String> { call("starts", "delete", &key).await }
    }
}
#[cfg(target_arch = "wasm32")]
pub use indexed::{IndexedDbStore, lock, unlock};

#[cfg(test)]
mod tests {
    use super::*;
    fn ready<F: std::future::Future>(f: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        match std::pin::pin!(f).poll(&mut cx) {
            std::task::Poll::Ready(result) => result,
            std::task::Poll::Pending => panic!("memory store must be immediately ready"),
        }
    }
    #[test]
    fn memory_store_roundtrips_records_and_orders_chunks() {
        ready(async {
            let store = MemoryStore::default();
            let start = PendingStart { key: "k".into(), recovery: "secret".into(), client_id: "c".into(), title: None, created_at: 0, state: "creating".into(), recording_id: None };
            store.put_start(&start).await.unwrap();
            assert_eq!(store.starts().await.unwrap(), vec![start]);
            let recovery = Recovery { recording: "r".into(), generation: Some(1), client_id: "c".into(), recovery_token: "secret".into(), final_sample_count: None, extra: Default::default() };
            assert!(!recovery.has_unreported_loss());
            let mut damaged = recovery.clone();
            damaged.extra.insert("captureLostSamples".into(), 42.into());
            assert!(damaged.has_unreported_loss());
            store.put_recovery(&recovery).await.unwrap();
            assert_eq!(store.recoveries().await.unwrap(), vec![recovery]);
            for seq in [1, 0] { store.put_chunk(&StoredChunk { recording: "r".into(), seq, start: seq * 2, samples: 2, bytes: vec![1, 2], sha256: "h".into() }).await.unwrap(); }
            assert_eq!(store.chunks("r").await.unwrap().iter().map(|c| c.seq).collect::<Vec<_>>(), vec![0, 1]);
            store.delete_chunk("r", 0).await.unwrap();
            store.delete_recovery("r").await.unwrap();
            store.delete_start("k").await.unwrap();
            assert_eq!(store.chunks("r").await.unwrap().len(), 1);
            assert!(store.recoveries().await.unwrap().is_empty());
            assert!(store.starts().await.unwrap().is_empty());
        });
    }
}
