// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests for download_abs_manifest ported from Python.
//!
//! Covers: basic downloading, directory creation, mtime updates, conflict resolution,
//! diff manifest deletions, validation, chunked files, symlinks, and hash cache.

use openjd_snapshots::{
    download_abs_manifest, hash_upload_abs_manifest, AbsManifest, AbsSnapshot, AbsSnapshotDiff,
    AsyncDataCache, DirEntry, DownloadOptions, FileConflictResolution, FileEntry,
    FileSystemDataCache, HashAlgorithm, HashUploadOptions, Manifest, DEFAULT_FILE_CHUNK_SIZE,
};
use std::sync::Arc;
use tempfile::TempDir;

fn make_snapshot(files: Vec<FileEntry>) -> AbsSnapshot {
    Manifest::new(HashAlgorithm::Xxh128, DEFAULT_FILE_CHUNK_SIZE).with_files(files)
}

fn make_diff(files: Vec<FileEntry>) -> AbsSnapshotDiff {
    Manifest::new(HashAlgorithm::Xxh128, DEFAULT_FILE_CHUNK_SIZE).with_files(files)
}

fn new_data_cache(tmp: &TempDir) -> Arc<FileSystemDataCache> {
    Arc::new(FileSystemDataCache::new(tmp.path().join("data")).unwrap())
}

async fn store(dc: &dyn AsyncDataCache, content: &[u8]) -> String {
    let hash = openjd_snapshots::hash::hash_data(content);
    dc.put_object(&hash, "xxh128", content.to_vec())
        .await
        .unwrap();
    hash
}

async fn hashed_entry(path: &str, content: &[u8], dc: &dyn AsyncDataCache) -> FileEntry {
    let hash = store(dc, content).await;
    // Use 2020-01-01T00:00:00 UTC — a realistic timestamp that works on all platforms
    // (Windows set_modified fails for timestamps near the Unix epoch).
    let mut e = FileEntry::file(path, content.len() as u64, 1_577_836_800_000_000);
    e.hash = Some(hash);
    e
}

// ===== Basic downloading =====

#[tokio::test]
async fn download_empty_manifest() {
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let manifest = make_snapshot(vec![]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.statistics.downloaded_files, 0);
    assert_eq!(result.statistics.total_bytes, 0);
}

#[tokio::test]
async fn download_single_file() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("output.txt");

    let entry = hashed_entry(&dest.to_string_lossy(), b"hello world", &*dc).await;
    let manifest = make_snapshot(vec![entry]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "hello world");
    assert_eq!(result.statistics.downloaded_files, 1);
    assert_eq!(result.statistics.downloaded_bytes, 11);
}

#[tokio::test]
async fn download_creates_parent_dirs() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("a/b/c/file.txt");

    let entry = hashed_entry(&dest.to_string_lossy(), b"nested", &*dc).await;
    let manifest = make_snapshot(vec![entry]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "nested");
}

#[tokio::test]
async fn download_multiple_files_with_subdirs() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let p1 = tmp.path().join("file1.txt");
    let p2 = tmp.path().join("file2.txt");
    let p3 = tmp.path().join("subdir/file3.txt");

    let manifest = make_snapshot(vec![
        hashed_entry(&p1.to_string_lossy(), b"Content 1", &*dc).await,
        hashed_entry(&p2.to_string_lossy(), b"Content 2", &*dc).await,
        hashed_entry(&p3.to_string_lossy(), b"Content 3", &*dc).await,
    ]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&p1).unwrap(), "Content 1");
    assert_eq!(std::fs::read_to_string(&p2).unwrap(), "Content 2");
    assert_eq!(std::fs::read_to_string(&p3).unwrap(), "Content 3");
    assert_eq!(result.statistics.downloaded_files, 3);
}

#[tokio::test]
async fn download_updates_mtime_in_manifest() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("file.txt");

    let entry = hashed_entry(&dest.to_string_lossy(), b"data", &*dc).await;
    let manifest = make_snapshot(vec![entry]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    // mtime should be restored to the manifest value (or close, depending on fs precision).
    // The hashed_entry helper uses 2020-01-01T00:00:00 UTC.
    let actual_mtime = result.manifest.files()[0].mtime.unwrap();
    let diff = actual_mtime.abs_diff(1_577_836_800_000_000);
    assert!(
        diff < 1_000_000,
        "mtime should be restored to manifest value, got {actual_mtime}"
    );
}

/// 1960-01-01T00:00:00 UTC in microseconds since the epoch.
const MTIME_1960: i64 = -315_619_200_000_000;

#[tokio::test]
async fn download_restores_pre_1970_mtime() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("old.txt");

    let mut entry = hashed_entry(&dest.to_string_lossy(), b"data", &*dc).await;
    entry.mtime = Some(MTIME_1960);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(make_snapshot(vec![entry])),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(result.manifest.files()[0].mtime, Some(MTIME_1960));
    let on_disk = std::fs::metadata(&dest).unwrap().modified().unwrap();
    assert_eq!(
        std::time::UNIX_EPOCH.duration_since(on_disk).unwrap(),
        std::time::Duration::from_secs(315_619_200)
    );
}

/// A manifest mtime at either end of the `i64` range is outside what some
/// platforms or filesystems can store. Download still succeeds, and the
/// returned manifest has the time the file has on disk.
#[tokio::test]
async fn download_with_extreme_mtime_returns_on_disk_mtime() {
    for mtime in [i64::MIN, i64::MAX] {
        let tmp = TempDir::new().unwrap();
        let cache_dir = TempDir::new().unwrap();
        let dc = new_data_cache(&cache_dir);
        let dest = tmp.path().join("extreme.txt");

        let mut entry = hashed_entry(&dest.to_string_lossy(), b"data", &*dc).await;
        entry.mtime = Some(mtime);
        let result = download_abs_manifest(
            &AbsManifest::Snapshot(make_snapshot(vec![entry])),
            dc.clone(),
            Default::default(),
        )
        .await
        .unwrap();

        let on_disk = std::fs::metadata(&dest).unwrap().modified().unwrap();
        // Microseconds since 1970, rounded down, computed in i128 so that
        // an on-disk time of exactly i64::MIN microseconds does not overflow.
        let on_disk_micros = match on_disk.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => i128::try_from(d.as_nanos()).unwrap().div_euclid(1000),
            Err(e) => (-i128::try_from(e.duration().as_nanos()).unwrap()).div_euclid(1000),
        };
        let on_disk_micros = i64::try_from(on_disk_micros).unwrap();
        assert_eq!(
            result.manifest.files()[0].mtime,
            Some(on_disk_micros),
            "manifest mtime {mtime}"
        );
    }
}

/// Sets a file's modification time.
fn set_mtime(path: &std::path::Path, time: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// 1960-01-01T00:00:00 UTC.
fn time_1960() -> std::time::SystemTime {
    std::time::UNIX_EPOCH - std::time::Duration::from_secs(315_619_200)
}

/// A file the hash cache lets download skip has the mtime it has on disk in
/// the returned manifest, not the manifest's, here a pre-1970 one.
#[tokio::test]
async fn hash_cache_skip_returns_on_disk_pre_1970_mtime() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hash_cache = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());
    let dest = tmp.path().join("old.txt");
    let options = || DownloadOptions {
        hash_cache: Some(hash_cache.clone()),
        ..Default::default()
    };

    // The first download writes the file at 1960 and caches its hash.
    let mut entry = hashed_entry(&dest.to_string_lossy(), b"data", &*dc).await;
    entry.mtime = Some(MTIME_1960);
    let first = AbsManifest::Snapshot(make_snapshot(vec![entry.clone()]));
    download_abs_manifest(&first, dc.clone(), options())
        .await
        .unwrap();

    // The second manifest has the same content at another mtime.
    entry.mtime = Some(1_577_836_800_000_000);
    let second = AbsManifest::Snapshot(make_snapshot(vec![entry]));
    let result = download_abs_manifest(&second, dc.clone(), options())
        .await
        .unwrap();

    assert_eq!(result.statistics.skipped_files, 1);
    assert_eq!(result.manifest.files()[0].mtime, Some(MTIME_1960));
}

/// As `hash_cache_skip_returns_on_disk_pre_1970_mtime`, for a chunked file,
/// which the hash cache matches chunk by chunk.
#[tokio::test]
async fn chunked_hash_cache_skip_returns_on_disk_pre_1970_mtime() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hash_cache = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());
    let options = || DownloadOptions {
        hash_cache: Some(hash_cache.clone()),
        ..Default::default()
    };

    let mut chunk_hashes = Vec::new();
    for chunk in [&b"AAAA"[..], b"BBBB", b"CC"] {
        chunk_hashes.push(store(&*dc, chunk).await);
    }
    let dest = tmp.path().join("chunked.bin");
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 10, MTIME_1960);
    entry.chunk_hashes = Some(chunk_hashes);
    let manifest = |entry: &FileEntry| {
        let m: AbsSnapshot =
            Manifest::new(HashAlgorithm::Xxh128, 4).with_files(vec![entry.clone()]);
        AbsManifest::Snapshot(m)
    };

    download_abs_manifest(&manifest(&entry), dc.clone(), options())
        .await
        .unwrap();
    entry.mtime = Some(1_577_836_800_000_000);
    let result = download_abs_manifest(&manifest(&entry), dc.clone(), options())
        .await
        .unwrap();

    assert_eq!(result.statistics.skipped_files, 1);
    assert_eq!(result.manifest.files()[0].mtime, Some(MTIME_1960));
}

/// A file the conflict policy skips has the mtime it has on disk in the
/// returned manifest.
#[tokio::test]
async fn conflict_skip_returns_on_disk_mtime() {
    for (on_disk, expected) in [(time_1960(), MTIME_1960), (std::time::UNIX_EPOCH, 0)] {
        let tmp = TempDir::new().unwrap();
        let cache_dir = TempDir::new().unwrap();
        let dc = new_data_cache(&cache_dir);
        let dest = tmp.path().join("existing.txt");
        std::fs::write(&dest, b"old content").unwrap();
        set_mtime(&dest, on_disk);

        let entry = hashed_entry(&dest.to_string_lossy(), b"new content", &*dc).await;
        let result = download_abs_manifest(
            &AbsManifest::Snapshot(make_snapshot(vec![entry])),
            dc.clone(),
            DownloadOptions {
                file_conflict_resolution: FileConflictResolution::Skip,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(result.statistics.skipped_files, 1);
        assert_eq!(
            result.manifest.files()[0].mtime,
            Some(expected),
            "on-disk time {on_disk:?}"
        );
    }
}

#[tokio::test]
async fn download_creates_manifest_dirs() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dir_path = tmp.path().join("new_dir");

    let manifest: AbsSnapshot = Manifest::new(HashAlgorithm::Xxh128, DEFAULT_FILE_CHUNK_SIZE)
        .with_dirs(vec![DirEntry::new(dir_path.to_string_lossy().to_string())]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert!(dir_path.is_dir());
}

// ===== Conflict resolution =====

#[tokio::test]
async fn conflict_skip() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("existing.txt");
    std::fs::write(&dest, b"old content").unwrap();

    let entry = hashed_entry(&dest.to_string_lossy(), b"new content", &*dc).await;
    let manifest = make_snapshot(vec![entry]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            file_conflict_resolution: FileConflictResolution::Skip,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "old content");
    assert_eq!(result.statistics.skipped_files, 1);
}

#[tokio::test]
async fn conflict_overwrite() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("existing.txt");
    std::fs::write(&dest, b"old content").unwrap();

    let entry = hashed_entry(&dest.to_string_lossy(), b"new content", &*dc).await;
    let manifest = make_snapshot(vec![entry]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new content");
}

#[tokio::test]
async fn conflict_create_copy() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("file.txt");
    std::fs::write(&dest, b"old").unwrap();

    let entry = hashed_entry(&dest.to_string_lossy(), b"new", &*dc).await;
    let manifest = make_snapshot(vec![entry]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            file_conflict_resolution: FileConflictResolution::CreateCopy,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "old");
    let copy = tmp.path().join("file (1).txt");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "new");
}

// ===== Diff manifest deletions =====

#[tokio::test]
async fn diff_deletes_files() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let file_to_delete = tmp.path().join("delete_me.txt");
    std::fs::write(&file_to_delete, b"bye").unwrap();
    let file_to_keep = tmp.path().join("keep_me.txt");
    std::fs::write(&file_to_keep, b"keep").unwrap();

    let manifest = make_diff(vec![FileEntry::deleted(
        file_to_delete.to_string_lossy().to_string(),
    )]);
    download_abs_manifest(
        &AbsManifest::Diff(manifest),
        dc.clone(),
        DownloadOptions {
            apply_deletes: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(!file_to_delete.exists());
    assert!(file_to_keep.exists());
}

#[tokio::test]
async fn diff_apply_deletes_false_skips_deletions() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let file_to_delete = tmp.path().join("delete_me.txt");
    std::fs::write(&file_to_delete, b"still here").unwrap();

    let manifest = make_diff(vec![FileEntry::deleted(
        file_to_delete.to_string_lossy().to_string(),
    )]);
    download_abs_manifest(
        &AbsManifest::Diff(manifest),
        dc.clone(),
        DownloadOptions {
            apply_deletes: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(file_to_delete.exists());
}

#[tokio::test]
async fn diff_deletes_empty_directory() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let dir_to_delete = tmp.path().join("empty_dir");
    std::fs::create_dir(&dir_to_delete).unwrap();

    let manifest: AbsSnapshotDiff = Manifest::new(HashAlgorithm::Xxh128, DEFAULT_FILE_CHUNK_SIZE)
        .with_dirs(vec![DirEntry {
            path: dir_to_delete.to_string_lossy().to_string(),
            deleted: true,
        }]);
    download_abs_manifest(
        &AbsManifest::Diff(manifest),
        dc.clone(),
        DownloadOptions {
            apply_deletes: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(!dir_to_delete.exists());
}

#[tokio::test]
async fn non_empty_directory_not_deleted() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let dir = tmp.path().join("non_empty");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("file.txt"), b"content").unwrap();

    let manifest: AbsSnapshotDiff = Manifest::new(HashAlgorithm::Xxh128, DEFAULT_FILE_CHUNK_SIZE)
        .with_dirs(vec![DirEntry {
            path: dir.to_string_lossy().to_string(),
            deleted: true,
        }]);
    download_abs_manifest(
        &AbsManifest::Diff(manifest),
        dc.clone(),
        DownloadOptions {
            apply_deletes: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(dir.exists());
    assert!(dir.join("file.txt").exists());
}

#[tokio::test]
async fn deletion_order_children_before_parents() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let parent = tmp.path().join("parent");
    let child = parent.join("child");
    std::fs::create_dir_all(&child).unwrap();
    let file_in_child = child.join("file.txt");
    std::fs::write(&file_in_child, b"content").unwrap();

    let manifest: AbsSnapshotDiff = Manifest::new(HashAlgorithm::Xxh128, DEFAULT_FILE_CHUNK_SIZE)
        .with_files(vec![FileEntry::deleted(
            file_in_child.to_string_lossy().to_string(),
        )])
        .with_dirs(vec![
            DirEntry {
                path: parent.to_string_lossy().to_string(),
                deleted: true,
            },
            DirEntry {
                path: child.to_string_lossy().to_string(),
                deleted: true,
            },
        ]);
    download_abs_manifest(
        &AbsManifest::Diff(manifest),
        dc.clone(),
        DownloadOptions {
            apply_deletes: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(!file_in_child.exists());
    assert!(!child.exists());
    assert!(!parent.exists());
}

// ===== Validation =====

#[tokio::test]
async fn rejects_file_with_no_hash() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("file.txt");

    // File entry with no hash and no chunk_hashes
    let entry = FileEntry::file(dest.to_string_lossy().to_string(), 100, 1000);
    let manifest = make_snapshot(vec![entry]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await;
    match result {
        Err(e) => assert!(e.to_string().contains("no hash"), "unexpected error: {e}"),
        Ok(_) => panic!("expected error for file with no hash"),
    }
}

// ===== Chunked download =====

#[tokio::test]
async fn download_chunked_file() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let chunks: Vec<&[u8]> = vec![b"aaa", b"bbb", b"ccc", b"ddd"];
    let mut chunk_hashes: Vec<String> = Vec::with_capacity(chunks.len());
    for c in &chunks {
        let h = openjd_snapshots::hash::hash_data(c);
        dc.put_object(&h, "xxh128", c.to_vec()).await.unwrap();
        chunk_hashes.push(h);
    }

    let dest = tmp.path().join("chunked.bin");
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 12, 1000);
    entry.chunk_hashes = Some(chunk_hashes);

    let manifest: AbsSnapshot = Manifest::new(HashAlgorithm::Xxh128, 3).with_files(vec![entry]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read(&dest).unwrap(), b"aaabbbcccddd");
}

// ===== Symlink download =====

#[cfg(unix)]
#[tokio::test]
async fn download_creates_symlink() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let target = tmp.path().join("target.txt");
    std::fs::write(&target, b"target content").unwrap();
    let link = tmp.path().join("link.txt");

    let manifest = make_snapshot(vec![FileEntry::symlink(
        link.to_string_lossy().to_string(),
        target.to_string_lossy().to_string(),
    )]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "target content");
}

// ===== Round trip =====

#[tokio::test]
async fn round_trip_upload_then_download() {
    let src_dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dst_dir = TempDir::new().unwrap();

    // Create source files
    std::fs::write(src_dir.path().join("hello.txt"), b"hello world").unwrap();
    std::fs::create_dir(src_dir.path().join("sub")).unwrap();
    std::fs::write(src_dir.path().join("sub/data.bin"), b"binary data").unwrap();

    let dc = new_data_cache(&cache_dir);

    // Upload
    let collect_result = openjd_snapshots::collect_abs_snapshot(
        &[src_dir.path().to_path_buf()],
        &[] as &[std::path::PathBuf],
        openjd_snapshots::CollectOptions::default(),
    )
    .unwrap();
    let upload_result = hash_upload_abs_manifest(
        &AbsManifest::Snapshot(collect_result),
        dc.clone(),
        HashUploadOptions::default(),
    )
    .await
    .unwrap();

    // Remap paths to destination
    let abs_snap = match upload_result.manifest {
        AbsManifest::Snapshot(s) => s,
        _ => panic!("expected snapshot"),
    };
    let rel = openjd_snapshots::subtree_snapshot(
        &abs_snap,
        &src_dir.path().to_string_lossy(),
        openjd_snapshots::SymlinkPolicy::ExcludeAll,
    )
    .unwrap();
    let dl_manifest =
        openjd_snapshots::join_snapshot(&rel, &dst_dir.path().to_string_lossy()).unwrap();

    // Download
    download_abs_manifest(
        &AbsManifest::Snapshot(dl_manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(dst_dir.path().join("hello.txt")).unwrap(),
        "hello world"
    );
    assert_eq!(
        std::fs::read(dst_dir.path().join("sub/data.bin")).unwrap(),
        b"binary data"
    );
}

// ===== Hash cache skip =====

#[tokio::test]
async fn hash_cache_skip_on_second_download() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("file.txt");
    let entry = hashed_entry(&dest.to_string_lossy(), b"hello", &*dc).await;
    let manifest = make_snapshot(vec![entry]);

    // First download
    let r1 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r1.statistics.downloaded_files, 1);
    assert_eq!(r1.statistics.skipped_files, 0);

    // Second download - should skip
    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.statistics.downloaded_files, 0);
    assert_eq!(r2.statistics.skipped_files, 1);
}

#[tokio::test]
async fn hash_cache_stale_mtime_redownloads() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("file.txt");
    let entry = hashed_entry(&dest.to_string_lossy(), b"original", &*dc).await;
    let manifest = make_snapshot(vec![entry]);

    // First download
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "original");

    // Modify file (changes mtime) - sleep to ensure mtime differs
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(&dest, "modified").unwrap();

    // Second download - mtime changed, should re-download
    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.statistics.downloaded_files, 1);
    assert_eq!(r2.statistics.skipped_files, 0);
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "original");
}

#[tokio::test]
async fn hash_cache_deleted_file_redownloads() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("file.txt");
    let entry = hashed_entry(&dest.to_string_lossy(), b"content", &*dc).await;
    let manifest = make_snapshot(vec![entry]);

    download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    std::fs::remove_file(&dest).unwrap();

    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.statistics.downloaded_files, 1);
    assert!(dest.exists());
}

#[tokio::test]
async fn without_hash_cache_always_downloads() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let dest = tmp.path().join("file.txt");
    let entry = hashed_entry(&dest.to_string_lossy(), b"content", &*dc).await;
    let manifest = make_snapshot(vec![entry]);

    let r1 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(r1.statistics.downloaded_files, 1);

    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(r2.statistics.downloaded_files, 1);
}

// ===== Atomic writes =====

#[tokio::test]
async fn no_temp_files_after_success() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dl_dir = tmp.path().join("download");
    std::fs::create_dir_all(&dl_dir).unwrap();

    let p1 = dl_dir.join("file1.txt");
    let p2 = dl_dir.join("file2.txt");
    let manifest = make_snapshot(vec![
        hashed_entry(&p1.to_string_lossy(), b"Content 1", &*dc).await,
        hashed_entry(&p2.to_string_lossy(), b"Content 2", &*dc).await,
    ]);

    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    let tmp_files: Vec<_> = std::fs::read_dir(&dl_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains("tmp"))
        .collect();
    assert!(tmp_files.is_empty(), "temp files left: {:?}", tmp_files);
}

#[tokio::test]
async fn atomic_write_produces_correct_content() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("atomic.txt");

    let entry = hashed_entry(&dest.to_string_lossy(), b"atomic content", &*dc).await;
    let manifest = make_snapshot(vec![entry]);

    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "atomic content");
}

// ===== Chunked file hash cache =====

#[tokio::test]
async fn chunked_download_round_trip_with_hash_cache() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let chunks: Vec<&[u8]> = vec![b"AAAA", b"BBBB", b"CC"];
    let mut chunk_hashes: Vec<String> = Vec::with_capacity(chunks.len());
    for c in &chunks {
        let h = openjd_snapshots::hash::hash_data(c);
        dc.put_object(&h, "xxh128", c.to_vec()).await.unwrap();
        chunk_hashes.push(h);
    }

    let dest = tmp.path().join("chunked.bin");
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 10, 1000);
    entry.chunk_hashes = Some(chunk_hashes);

    let manifest: AbsSnapshot = Manifest::new(HashAlgorithm::Xxh128, 4).with_files(vec![entry]);

    // First download
    let r1 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r1.statistics.downloaded_files, 1);
    assert_eq!(std::fs::read(&dest).unwrap(), b"AAAABBBBCC");

    // Second download - file exists with same content, chunked files
    // now use per-chunk hash cache entries, so they get skipped
    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.statistics.skipped_files, 1);
    assert_eq!(r2.statistics.downloaded_files, 0);
}

use std::sync::atomic::{AtomicUsize, Ordering};

// ===== Progress callback and parallelism tests =====

#[tokio::test]
async fn download_progress_callback_invoked() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let p1 = tmp.path().join("a.txt");
    let p2 = tmp.path().join("b.txt");
    let manifest = make_snapshot(vec![
        hashed_entry(&p1.to_string_lossy(), b"aaa", &*dc).await,
        hashed_entry(&p2.to_string_lossy(), b"bbb", &*dc).await,
    ]);

    let call_count = Arc::new(AtomicUsize::new(0));
    let cc = call_count.clone();

    let _ = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            on_progress: Some(Box::new(move |_stats| {
                cc.fetch_add(1, Ordering::Relaxed);
                true
            })),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(call_count.load(Ordering::Relaxed) >= 1);
}

#[tokio::test]
async fn download_progress_callback_cancel() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let mut files = Vec::new();
    for i in 0..20 {
        let p = tmp.path().join(format!("f{i}.txt"));
        files.push(hashed_entry(&p.to_string_lossy(), b"data", &*dc).await);
    }

    let manifest = make_snapshot(files);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            on_progress: Some(Box::new(|_| false)),
            max_workers: Some(1),
            ..Default::default()
        },
    )
    .await;

    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("cancelled"));
}

#[tokio::test]
async fn parallel_download_produces_same_results() {
    let tmp1 = TempDir::new().unwrap();
    let tmp2 = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let mut files_seq = Vec::new();
    let mut files_par = Vec::new();
    for i in 0..10 {
        let content = format!("content_{i}");
        let p1 = tmp1.path().join(format!("f{i}.txt"));
        let p2 = tmp2.path().join(format!("f{i}.txt"));
        let hash = store(&*dc, content.as_bytes()).await;
        let mut e1 = FileEntry::file(p1.to_string_lossy().to_string(), content.len() as u64, 1000);
        e1.hash = Some(hash.clone());
        let mut e2 = FileEntry::file(p2.to_string_lossy().to_string(), content.len() as u64, 1000);
        e2.hash = Some(hash);
        files_seq.push(e1);
        files_par.push(e2);
    }

    let m_seq = make_snapshot(files_seq);
    let m_par = make_snapshot(files_par);

    download_abs_manifest(
        &AbsManifest::Snapshot(m_seq),
        dc.clone(),
        DownloadOptions {
            max_workers: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    download_abs_manifest(
        &AbsManifest::Snapshot(m_par),
        dc.clone(),
        DownloadOptions {
            max_workers: Some(4),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    for i in 0..10 {
        let content = format!("content_{i}");
        let f1 = tmp1.path().join(format!("f{i}.txt"));
        let f2 = tmp2.path().join(format!("f{i}.txt"));
        assert_eq!(std::fs::read_to_string(&f1).unwrap(), content);
        assert_eq!(std::fs::read_to_string(&f2).unwrap(), content);
    }
}

// ---------------------------------------------------------------------------
// Progress metadata tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn download_progress_fields_populated() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("out.txt");
    let manifest = make_snapshot(vec![
        hashed_entry(&dest.to_string_lossy(), b"hello", &*dc).await,
    ]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions::default(),
    )
    .await
    .unwrap();
    assert!(result.statistics.total_time > 0.0);
    assert!(result.statistics.rate >= 0.0);
    assert!((result.statistics.progress - 100.0).abs() < 0.01);
}

#[tokio::test]
async fn download_progress_zero_for_empty_manifest() {
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let manifest = make_snapshot(vec![]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.statistics.total_files, 0);
    assert_eq!(result.statistics.progress, 0.0);
}

#[tokio::test]
async fn download_progress_callback_receives_timing() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let mut files = Vec::new();
    for i in 0..5 {
        let p = tmp.path().join(format!("f{i}.txt"));
        files.push(
            hashed_entry(
                &p.to_string_lossy(),
                format!("content{i}").repeat(100).as_bytes(),
                &*dc,
            )
            .await,
        );
    }
    let manifest = make_snapshot(files);
    let times = Arc::new(std::sync::Mutex::new(Vec::new()));
    let t = times.clone();
    let _ = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            on_progress: Some(Box::new(move |stats| {
                t.lock().unwrap().push(stats.total_time);
                true
            })),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let t = times.lock().unwrap();
    assert!(!t.is_empty());
    for i in 1..t.len() {
        assert!(t[i] >= t[i - 1], "total_time not monotonic");
    }
}

#[tokio::test]
async fn download_progress_rate_positive() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("big.txt");
    let manifest = make_snapshot(vec![
        hashed_entry(&dest.to_string_lossy(), &vec![0u8; 10000], &*dc).await,
    ]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions::default(),
    )
    .await
    .unwrap();
    assert!(result.statistics.rate > 0.0);
}

// ===== Progress message tests =====

#[tokio::test]
async fn download_progress_message_contains_rate() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("out.txt");
    let manifest = make_snapshot(vec![
        hashed_entry(&dest.to_string_lossy(), b"rate test", &*dc).await,
    ]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions::default(),
    )
    .await
    .unwrap();
    assert!(
        result.statistics.progress_message.contains("/s)"),
        "message: {}",
        result.statistics.progress_message
    );
}

#[tokio::test]
async fn download_progress_message_contains_elapsed_time() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("out.txt");
    let manifest = make_snapshot(vec![
        hashed_entry(&dest.to_string_lossy(), b"time test", &*dc).await,
    ]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions::default(),
    )
    .await
    .unwrap();
    // Message should contain "in X.XXs"
    assert!(
        result.statistics.progress_message.contains("in "),
        "message: {}",
        result.statistics.progress_message
    );
    assert!(
        result.statistics.progress_message.contains("s"),
        "message: {}",
        result.statistics.progress_message
    );
}

#[tokio::test]
async fn download_final_statistics_transfer_rate_calculation() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("out.txt");
    let content = vec![0u8; 10000];
    let manifest = make_snapshot(vec![
        hashed_entry(&dest.to_string_lossy(), &content, &*dc).await,
    ]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions::default(),
    )
    .await
    .unwrap();
    // rate should be approximately total_bytes / total_time
    let expected = result.statistics.total_bytes as f64 / result.statistics.total_time;
    assert!(
        (result.statistics.rate - expected).abs() < 1.0,
        "rate {} != expected {}",
        result.statistics.rate,
        expected
    );
}

// ===== Symlink policy and delete edge cases =====

#[cfg(unix)]
#[tokio::test]
async fn download_excludes_symlinks_with_exclude_policy() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let file_path = tmp.path().join("file.txt");
    let link_path = tmp.path().join("link.txt");

    let manifest = make_snapshot(vec![
        hashed_entry(&file_path.to_string_lossy(), b"real file", &*dc).await,
        FileEntry::symlink(
            link_path.to_string_lossy().to_string(),
            file_path.to_string_lossy().to_string(),
        ),
    ]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            symlink_policy: openjd_snapshots::SymlinkPolicy::ExcludeAll,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(file_path.exists());
    assert!(!link_path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn diff_deletes_symlink() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let target = tmp.path().join("target.txt");
    std::fs::write(&target, b"target content").unwrap();
    let link = tmp.path().join("link.txt");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let manifest = make_diff(vec![FileEntry::deleted(link.to_string_lossy().to_string())]);
    download_abs_manifest(
        &AbsManifest::Diff(manifest),
        dc.clone(),
        DownloadOptions {
            apply_deletes: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(!link.exists());
    assert!(target.exists());
}

#[tokio::test]
async fn snapshot_manifest_ignores_apply_deletes() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let existing = tmp.path().join("existing.txt");
    std::fs::write(&existing, b"keep me").unwrap();

    let manifest = make_snapshot(vec![]);
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            apply_deletes: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(existing.exists());
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "keep me");
}

// ===== Chunked download tests =====

async fn chunked_entry(
    path: &str,
    chunks: &[&[u8]],
    chunk_size: i64,
    dc: &dyn AsyncDataCache,
) -> (FileEntry, AbsSnapshot) {
    let total: u64 = chunks.iter().map(|c| c.len() as u64).sum();
    let mut chunk_hashes: Vec<String> = Vec::with_capacity(chunks.len());
    for c in chunks {
        let h = openjd_snapshots::hash::hash_data(c);
        dc.put_object(&h, "xxh128", c.to_vec()).await.unwrap();
        chunk_hashes.push(h);
    }
    let mut entry = FileEntry::file(path, total, 1_577_836_800_000_000);
    entry.chunk_hashes = Some(chunk_hashes);
    let manifest: AbsSnapshot =
        Manifest::new(HashAlgorithm::Xxh128, chunk_size).with_files(vec![entry.clone()]);
    (entry, manifest)
}

#[tokio::test]
async fn download_mixed_regular_and_chunked_files() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let regular_path = tmp.path().join("regular.txt");
    let regular = hashed_entry(&regular_path.to_string_lossy(), b"whole file", &*dc).await;

    let chunked_path = tmp.path().join("chunked.bin");
    let chunks: &[&[u8]] = &[b"AA", b"BB", b"CC"];
    let mut chunk_hashes: Vec<String> = Vec::with_capacity(chunks.len());
    for c in chunks {
        let h = openjd_snapshots::hash::hash_data(c);
        dc.put_object(&h, "xxh128", c.to_vec()).await.unwrap();
        chunk_hashes.push(h);
    }
    let mut chunked = FileEntry::file(chunked_path.to_string_lossy().to_string(), 6, 1000);
    chunked.chunk_hashes = Some(chunk_hashes);

    let manifest: AbsSnapshot =
        Manifest::new(HashAlgorithm::Xxh128, 2).with_files(vec![regular, chunked]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(&regular_path).unwrap(),
        "whole file"
    );
    assert_eq!(std::fs::read(&chunked_path).unwrap(), b"AABBCC");
    assert_eq!(result.statistics.downloaded_files, 2);
}

#[tokio::test]
async fn download_chunked_file_conflict_skip() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let dest = tmp.path().join("chunked.bin");
    std::fs::write(&dest, b"old data").unwrap();

    let (_, manifest) = chunked_entry(&dest.to_string_lossy(), &[b"new", b"dat"], 3, &*dc).await;

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            file_conflict_resolution: FileConflictResolution::Skip,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "old data");
    assert_eq!(result.statistics.skipped_files, 1);
}

#[tokio::test]
async fn download_chunked_file_conflict_overwrite() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let dest = tmp.path().join("chunked.bin");
    std::fs::write(&dest, b"old data").unwrap();

    let (_, manifest) = chunked_entry(&dest.to_string_lossy(), &[b"new", b"dat"], 3, &*dc).await;

    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    assert_eq!(std::fs::read(&dest).unwrap(), b"newdat");
}

#[tokio::test]
async fn download_chunked_file_preserves_mtime() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let dest = tmp.path().join("chunked.bin");
    let (_, manifest) = chunked_entry(&dest.to_string_lossy(), &[b"XX", b"YY"], 2, &*dc).await;

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    let actual_mtime = result.manifest.files()[0].mtime.unwrap();
    let diff = actual_mtime.abs_diff(1_577_836_800_000_000);
    assert!(
        diff < 1_000_000,
        "mtime should be restored to manifest value, got {actual_mtime}"
    );
}

// ===== Chunked hash cache tests =====

#[tokio::test]
async fn chunked_file_downloaded_when_hash_mismatch() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("chunked.bin");

    // First download with old content
    let (_, manifest_old) =
        chunked_entry(&dest.to_string_lossy(), &[b"old", b"dat"], 3, &*dc).await;
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest_old),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"olddat");

    // Now create a new manifest with different chunk content
    let (_, manifest_new) =
        chunked_entry(&dest.to_string_lossy(), &[b"NEW", b"DAT"], 3, &*dc).await;

    let r = download_abs_manifest(
        &AbsManifest::Snapshot(manifest_new),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(r.statistics.downloaded_files, 1);
    assert_eq!(std::fs::read(&dest).unwrap(), b"NEWDAT");
}

#[tokio::test]
async fn hash_cache_updated_after_chunked_download() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("chunked.bin");
    let (_, manifest) = chunked_entry(&dest.to_string_lossy(), &[b"AA", b"BB"], 2, &*dc).await;

    // First download populates hash cache
    let r1 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r1.statistics.downloaded_files, 1);

    // Second download should skip via hash cache
    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.statistics.skipped_files, 1);
    assert_eq!(r2.statistics.downloaded_files, 0);
}

#[tokio::test]
async fn second_download_skips_chunked_file() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("chunked.bin");
    let (_, manifest) =
        chunked_entry(&dest.to_string_lossy(), &[b"abc", b"def", b"gh"], 3, &*dc).await;

    download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let content_after_first = std::fs::read(&dest).unwrap();
    assert_eq!(content_after_first, b"abcdefgh");

    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(r2.statistics.downloaded_files, 0);
    assert_eq!(r2.statistics.skipped_files, 1);
    // File content unchanged
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcdefgh");
}

// ===== Validation tests =====

#[test]
fn download_relative_path_raises_error() {
    // AbsSnapshot (Manifest<Abs, Full>) validates paths via validate().
    // A relative path in an absolute manifest should be rejected.
    let entry = FileEntry::file("relative/path.txt", 5, 1000);
    let manifest: AbsSnapshot =
        Manifest::new(HashAlgorithm::Xxh128, DEFAULT_FILE_CHUNK_SIZE).with_files(vec![entry]);
    let result = manifest.validate();
    assert!(result.is_err(), "expected error for relative path");
    assert!(
        result.unwrap_err().to_string().contains("absolute"),
        "error should mention absolute path requirement"
    );
}

// ===== Progress tests =====

#[tokio::test]
async fn download_progress_with_hash_cache_hits() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("file.txt");
    let entry = hashed_entry(&dest.to_string_lossy(), b"cached content", &*dc).await;
    let manifest = make_snapshot(vec![entry]);

    // First download to populate cache
    download_abs_manifest(
        &AbsManifest::Snapshot(manifest.clone()),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // Second download — should be a cache hit (skipped)
    let r2 = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(r2.statistics.skipped_files, 1);
    assert_eq!(r2.statistics.downloaded_files, 0);
    assert_eq!(r2.statistics.skipped_bytes, 14);
}

#[tokio::test]
async fn download_progress_total_time_increases_monotonically() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let mut files = Vec::new();
    for i in 0..10 {
        let p = tmp.path().join(format!("f{i}.txt"));
        files.push(
            hashed_entry(
                &p.to_string_lossy(),
                format!("data_{i}").repeat(50).as_bytes(),
                &*dc,
            )
            .await,
        );
    }
    let manifest = make_snapshot(files);

    let times = Arc::new(std::sync::Mutex::new(Vec::new()));
    let t = times.clone();

    download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        DownloadOptions {
            on_progress: Some(Box::new(move |stats| {
                t.lock().unwrap().push(stats.total_time);
                true
            })),
            max_workers: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let t = times.lock().unwrap();
    assert!(!t.is_empty(), "progress callback should have been called");
    for i in 1..t.len() {
        assert!(
            t[i] >= t[i - 1],
            "total_time not monotonically increasing: {} < {}",
            t[i],
            t[i - 1]
        );
    }
}

// ===== Corrupted data tests =====

#[tokio::test]
async fn download_with_corrupted_cache_object() {
    // Store wrong content under a valid hash — verification catches it
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let real_hash = openjd_snapshots::hash::hash_data(b"correct content");
    // Store wrong bytes under the real hash
    dc.put_object(&real_hash, "xxh128", b"WRONG".to_vec())
        .await
        .unwrap();

    let dest = tmp.path().join("file.txt");
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 15, 1000);
    entry.hash = Some(real_hash);

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(make_snapshot(vec![entry])),
        dc.clone(),
        Default::default(),
    )
    .await;

    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("hash mismatch"),
        "expected hash mismatch error, got: {err}"
    );
}

#[tokio::test]
async fn download_with_truncated_cache_object() {
    // Store truncated content — verification catches the mismatch
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let real_hash = openjd_snapshots::hash::hash_data(b"full file content here");
    dc.put_object(&real_hash, "xxh128", b"full".to_vec())
        .await
        .unwrap();

    let dest = tmp.path().join("file.txt");
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 21, 1000);
    entry.hash = Some(real_hash);

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(make_snapshot(vec![entry])),
        dc.clone(),
        Default::default(),
    )
    .await;

    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("hash mismatch"),
        "expected hash mismatch error, got: {err}"
    );
}

#[tokio::test]
async fn download_missing_object_returns_error() {
    // Manifest references a hash not present in the data cache
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let dest = tmp.path().join("file.txt");
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 10, 1000);
    entry.hash = Some("nonexistent_hash_value_here00".into());

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(make_snapshot(vec![entry])),
        dc.clone(),
        Default::default(),
    )
    .await;

    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("IO error"));
}

#[tokio::test]
async fn stale_hash_cache_triggers_redownload() {
    // Hash cache has an old hash for the file, but manifest has a new hash.
    // Download should not skip — it should re-download.
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc_dir = TempDir::new().unwrap();
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());

    let dest = tmp.path().join("file.txt");

    // First: download old content
    let old_hash = store(&*dc, b"old content").await;
    let mut old_entry = FileEntry::file(dest.to_string_lossy().to_string(), 11, 1000);
    old_entry.hash = Some(old_hash);

    download_abs_manifest(
        &AbsManifest::Snapshot(make_snapshot(vec![old_entry])),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "old content");

    // Now: manifest has new hash, file on disk has old content with cached mtime
    let new_hash = store(&*dc, b"new content").await;
    let actual_mtime = dest
        .metadata()
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64;
    let mut new_entry = FileEntry::file(dest.to_string_lossy().to_string(), 11, actual_mtime);
    new_entry.hash = Some(new_hash);

    let r = download_abs_manifest(
        &AbsManifest::Snapshot(make_snapshot(vec![new_entry])),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // Hash cache had old_hash for this mtime, but manifest wants new_hash → re-download
    assert_eq!(r.statistics.downloaded_files, 1);
    assert_eq!(r.statistics.skipped_files, 0);
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new content");
}

#[tokio::test]
async fn corrupted_chunked_cache_object() {
    // One chunk has wrong content — verification catches the mismatch
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);

    let chunk1_hash = openjd_snapshots::hash::hash_data(b"AAAA");
    let chunk2_hash = openjd_snapshots::hash::hash_data(b"BBBB");

    // Store chunk1 correctly, chunk2 with wrong content
    dc.put_object(&chunk1_hash, "xxh128", b"AAAA".to_vec())
        .await
        .unwrap();
    dc.put_object(&chunk2_hash, "xxh128", b"XX".to_vec())
        .await
        .unwrap();

    let dest = tmp.path().join("chunked.bin");
    let chunk_size = 4i64;
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 8, 1000);
    entry.chunk_hashes = Some(vec![chunk1_hash, chunk2_hash]);

    let manifest: AbsSnapshot =
        Manifest::new(HashAlgorithm::Xxh128, chunk_size).with_files(vec![entry]);

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await;

    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("hash mismatch"),
        "expected hash mismatch error, got: {err}"
    );
}

// ===== mtime restoration tests =====

#[tokio::test]
async fn download_restores_mtime_from_manifest() {
    // The downloaded file's mtime should be set to the manifest value,
    // not left as the time of download.
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("file.txt");

    // Use a specific mtime in the past (2020-01-01T00:00:00 UTC in microseconds)
    let manifest_mtime: i64 = 1_577_836_800_000_000;
    let hash = store(&*dc, b"mtime test").await;
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 10, manifest_mtime);
    entry.hash = Some(hash);

    let manifest = make_snapshot(vec![entry]);
    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    // The file on disk should have mtime close to the manifest value
    let on_disk_mtime = dest
        .metadata()
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64;
    let diff = on_disk_mtime.abs_diff(manifest_mtime);
    // Allow up to 1 second of precision loss (FAT32 has 2s granularity,
    // but ext4/tmpfs should be exact or within microseconds)
    assert!(
        diff < 1_000_000,
        "on-disk mtime {on_disk_mtime} should be close to manifest mtime {manifest_mtime}, diff={diff}us"
    );

    // The returned manifest should have the read-back mtime (matches disk exactly)
    let returned_mtime = result.manifest.files()[0].mtime.unwrap();
    assert_eq!(returned_mtime, on_disk_mtime);
}

#[tokio::test]
async fn download_restores_mtime_chunked() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let dest = tmp.path().join("chunked.bin");

    let manifest_mtime: i64 = 1_577_836_800_000_000;
    let chunk_size = 4i64;
    let h1 = store(&*dc, b"aaaa").await;
    let h2 = store(&*dc, b"bbbb").await;
    let mut entry = FileEntry::file(dest.to_string_lossy().to_string(), 8, manifest_mtime);
    entry.chunk_hashes = Some(vec![h1, h2]);

    let manifest: AbsSnapshot =
        Manifest::new(HashAlgorithm::Xxh128, chunk_size).with_files(vec![entry]);

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(manifest),
        dc.clone(),
        Default::default(),
    )
    .await
    .unwrap();

    let on_disk_mtime = dest
        .metadata()
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64;
    let diff = on_disk_mtime.abs_diff(manifest_mtime);
    assert!(
        diff < 1_000_000,
        "on-disk mtime {on_disk_mtime} should be close to manifest mtime {manifest_mtime}, diff={diff}us"
    );
    assert_eq!(result.manifest.files()[0].mtime.unwrap(), on_disk_mtime);
}

/// Declared sizes come from the caller's manifest. Two files declared at 2^63
/// bytes on each download path (whole-file hash-cache skip, chunk hash-cache
/// skip, conflict skip, and download) must not overflow the statistics: every
/// byte counter and the downloaded-plus-skipped sum behind `rate` and
/// `progress` saturate.
#[tokio::test]
async fn statistics_saturate_on_huge_declared_sizes() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let hc_dir = TempDir::new().unwrap();
    let dc = new_data_cache(&cache_dir);
    let hc = Arc::new(openjd_snapshots::HashCache::new(hc_dir.path()).unwrap());
    let huge = 1u64 << 63;
    let cs = DEFAULT_FILE_CHUNK_SIZE as u64;
    let mtime_of = |p: &std::path::Path| {
        std::fs::metadata(p)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as i64
    };
    let mut files = Vec::new();
    for i in 0..8 {
        let dest = tmp.path().join(format!("f{i}.txt"));
        let mut e = hashed_entry(&dest.to_string_lossy(), b"x", &*dc).await;
        e.size = Some(huge);
        let hash = e.hash.clone().unwrap();
        match i {
            // Whole-file hash-cache hit.
            0 | 1 => {
                std::fs::write(&dest, b"x").unwrap();
                hc.put(
                    &dest,
                    "xxh128",
                    0,
                    openjd_snapshots::hash_cache::WHOLE_FILE_RANGE_END,
                    &hash,
                    mtime_of(&dest),
                )
                .unwrap();
            }
            // Chunk hash-cache hit: one chunk, cached for its range.
            2 | 3 => {
                std::fs::write(&dest, b"x").unwrap();
                hc.put(&dest, "xxh128", 0, cs as i64, &hash, mtime_of(&dest))
                    .unwrap();
                e.hash = None;
                e.chunk_hashes = Some(vec![hash]);
            }
            // Exists, not cached: skipped by the conflict policy.
            4 | 5 => std::fs::write(&dest, b"x").unwrap(),
            // Missing: downloaded.
            _ => {}
        }
        files.push(e);
    }

    let result = download_abs_manifest(
        &AbsManifest::Snapshot(make_snapshot(files)),
        dc.clone(),
        DownloadOptions {
            hash_cache: Some(hc),
            file_conflict_resolution: FileConflictResolution::Skip,
            max_workers: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let s = &result.statistics;
    assert_eq!(s.skipped_files, 6);
    assert_eq!(s.downloaded_files, 2);
    assert_eq!(s.total_bytes, u64::MAX);
    assert_eq!(s.skipped_bytes, u64::MAX);
    assert_eq!(s.downloaded_bytes, u64::MAX);
    assert_eq!(s.progress, 100.0);
}
