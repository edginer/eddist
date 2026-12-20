//! Cloudflare cache rules for archived threads, shared by eddist-server, which sets
//! the TTLs, and eddist-admin, which purges the URLs.

/// Edge TTL for `/kako/` dat and the dat-to-kako redirect while purging is enabled:
/// admin purges them on every change, so the edge can keep them long.
pub const ARCHIVE_PURGEABLE_S_MAXAGE: u32 = 7 * 24 * 60 * 60;
/// Edge TTL for `/kako/` dat while purging is disabled.
pub const KAKO_DEFAULT_S_MAXAGE: u32 = 3600;
/// Edge TTL for the dat-to-kako redirect while purging is disabled.
pub const ARCHIVE_REDIRECT_DEFAULT_S_MAXAGE: u32 = 86400;

/// `/{board}/kako/{first 4}/{first 5}/{thread}.dat`. `thread_number` must have at
/// least 5 ASCII digits.
pub fn kako_dat_path(board_key: &str, thread_number: &str) -> String {
    format!(
        "/{board_key}/kako/{}/{}/{thread_number}.dat",
        &thread_number[0..4],
        &thread_number[0..5],
    )
}

/// Every path Cloudflare may cache for an archived thread: the kako dat and the
/// redirect to it.
pub fn archived_thread_paths(board_key: &str, thread_number: u64) -> [String; 2] {
    let thread_number = thread_number.to_string();
    [
        format!("/{board_key}/dat/{thread_number}.dat"),
        kako_dat_path(board_key, &thread_number),
    ]
}

/// Joins each comma-separated origin with each path, ignoring blank entries and
/// trailing slashes.
pub fn purge_urls(base_urls: &str, paths: &[String]) -> Vec<String> {
    base_urls
        .split(',')
        .map(|base| base.trim().trim_end_matches('/'))
        .filter(|base| !base.is_empty())
        .flat_map(|base| paths.iter().map(move |path| format!("{base}{path}")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purge_urls_cover_every_origin_and_path() {
        let paths = archived_thread_paths("news", 1700000000);
        assert_eq!(
            purge_urls(" https://a.example/ ,, https://b.example", &paths),
            [
                "https://a.example/news/dat/1700000000.dat",
                "https://a.example/news/kako/1700/17000/1700000000.dat",
                "https://b.example/news/dat/1700000000.dat",
                "https://b.example/news/kako/1700/17000/1700000000.dat",
            ]
        );
    }
}
