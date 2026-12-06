use std::{collections::HashSet, env, str::FromStr, time::Duration};

use aws_sdk_s3::{
    Client,
    config::{Credentials, Region},
    error::SdkError,
    operation::head_object::HeadObjectError,
    primitives::ByteStream,
    types::{Delete, ObjectIdentifier},
};
use chrono::{TimeDelta, TimeZone, Timelike, Utc};
use cron::Schedule;
use eddist_core::{
    domain::{authed_token_backup::AUTHED_TOKENS_S3_PREFIX, res::get_1001_sjis_bytes},
    redis_keys::unsafe_threads_key,
    server_settings::{KEY_AUTHOR_ID_SEARCH_DAYS, author_id_search_window},
    tracing::init_tracing,
    utils::{is_authed_token_backup_enabled, is_prod},
};
use redis::AsyncCommands;
use repository::StaleAuthedTokenKind;
use sea_orm::{ConnectOptions, Database};
use tokio::time::sleep;
use uuid::Uuid;

#[cfg(test)]
mod integration_tests;
mod repository;

const PENDING_AUTHED_TOKEN_RETENTION: TimeDelta = TimeDelta::days(7);
// Margin over the 365-day edge-token cookie refreshed on every write.
const IDLE_AUTHED_TOKEN_RETENTION: TimeDelta = TimeDelta::days(400);
const CLEANUP_BATCH_SIZE: u64 = 1000;
const BACKUP_DELETE_ATTEMPTS: usize = 3;
const RESPONSE_LOOKUP_DELETE_BATCH_SIZE: u64 = 5000;

#[tokio::main]
async fn main() {
    if !is_prod() {
        dotenvy::dotenv().unwrap();
    }

    init_tracing();

    // Jobs:
    // - inactivate and archive (not to show thread list),
    // - archive (move to archive table)
    // - convert (to dat text file compressed by gzip and delete responses, and publish to S3 compatible storage)

    let args = std::env::args().collect::<Vec<String>>();
    if args.len() < 2 {
        eprintln!("Usage: eddist-cron <job> [args...]");
        std::process::exit(1);
    }

    let executed_time = Utc::now();
    let mut connect_options = ConnectOptions::new(env::var("DATABASE_URL").unwrap());
    connect_options
        .sqlx_logging(false)
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(25));
    let db = Database::connect(connect_options).await.unwrap();
    let repo = repository::Repository::new(db);

    log::info!("Application started with args: {args:?}");

    // TODO: logging
    match args[1].as_str() {
        "inactivate" => {
            // inactivate and archive
            // - inactivate (set active to false, archived to true)

            let redis_conn = redis::Client::open(env::var("REDIS_URL").unwrap())
                .unwrap()
                .get_connection_manager()
                .await
                .unwrap();

            let boards = repo.get_all_boards_info().await.unwrap();
            let mut tasks = Vec::new();

            for b in boards {
                if let (Some(cron), Some(trigger)) = (
                    b.threads_archive_cron,
                    b.threads_archive_trigger_thread_count,
                ) {
                    let schedule = match Schedule::from_str(&cron) {
                        Ok(schedule) => schedule,
                        Err(e) => {
                            log::error!(
                                "`inactivate` Cronjob for board: {} has an invalid cron expression `{cron}`: {e}",
                                b.board_key
                            );
                            continue;
                        }
                    };
                    let next = schedule
                        .after(
                            &Utc::now()
                                .checked_sub_signed(TimeDelta::minutes(1))
                                .unwrap(),
                        )
                        .next()
                        .unwrap();

                    // Execute when current time is next(only minute)
                    let next = next.with_second(0).unwrap();
                    let executed_time = executed_time
                        .with_second(0)
                        .unwrap()
                        .with_nanosecond(0)
                        .unwrap();

                    if executed_time != next {
                        log::info!(
                            "`inactivate` Cronjob for board: {} is not executed, current time: {}, next time: {}",
                            b.board_key,
                            executed_time,
                            next
                        );
                        continue;
                    }

                    // Create parallel task for each board
                    let repo_clone = repo.clone();
                    let mut redis_conn = redis_conn.clone();
                    let board_key = b.board_key.clone();

                    let task = tokio::spawn(async move {
                        // Randomize thread archive timing (0-59 seconds)
                        let random_delay = rand::random::<u64>() % 60;
                        sleep(Duration::from_secs(random_delay)).await;

                        if let Err(e) = repo_clone
                            .update_threads_to_inactive(&board_key, trigger as u32)
                            .await
                        {
                            log::error!("`inactivate` Cronjob for board: {board_key} failed: {e}");
                            return Err(e);
                        }

                        log::info!("`inactivate` Cronjob for board: {board_key} is executed");

                        // Purge newly inactive threads from the safe-mode unsafe set
                        match repo_clone
                            .get_inactive_thread_numbers_for_board(&board_key)
                            .await
                        {
                            Ok(thread_numbers) if !thread_numbers.is_empty() => {
                                let key = unsafe_threads_key(&board_key);
                                if let Err(e) =
                                    redis_conn.srem::<_, _, ()>(&key, thread_numbers).await
                                {
                                    log::error!(
                                        "Failed to purge unsafe threads for board {board_key}: {e}"
                                    );
                                }
                            }
                            Ok(_) => {}
                            Err(e) => {
                                log::error!(
                                    "Failed to get inactive thread numbers for board {board_key}: {e}"
                                );
                            }
                        }

                        Ok(())
                    });

                    tasks.push(task);
                }
            }

            // Wait for all tasks to complete
            let results = futures::future::join_all(tasks).await;
            let mut success_count = 0;
            let mut error_count = 0;

            for result in results {
                match result {
                    Ok(Ok(())) => success_count += 1,
                    Ok(Err(_)) => error_count += 1,
                    Err(e) => {
                        log::error!("Task panicked: {}", e);
                        error_count += 1;
                    }
                }
            }

            if error_count > 0 {
                log::error!("Some tasks failed: Success: {success_count}, Errors: {error_count}");
            } else {
                log::info!("All tasks completed successfully");
            }
        }
        "archive" => {
            // archive
            // - archive (move to archive table)
            let boards = repo.get_all_boards_info().await.unwrap();
            for board in boards {
                let threads = repo
                    .get_threads_with_archive_converted(&board.board_key, true)
                    .await
                    .unwrap();
                for (_, _, id, _) in threads {
                    repo.archive_thread_and_responses(id).await.unwrap();
                }
            }
        }
        "convert" => {
            // convert
            // - convert (to dat text file compressed by gzip and delete responses, and publish to S3 compatible storage)
            let boards = repo.get_all_boards_info().await.unwrap();
            let (s3_client, s3_bucket_name) = make_s3_client();

            for board in boards {
                let threads = repo
                    .get_threads_with_archive_converted(&board.board_key, false)
                    .await
                    .unwrap();

                for (title, thread_number, id, last_modified_at) in threads {
                    let mut admin_dat = Vec::new();
                    let mut dat = Vec::new();

                    let responses = repo.get_thread_responses(id).await.unwrap();
                    for (idx, (res, client_info, authed_token_id)) in responses.iter().enumerate() {
                        let admin_res = if idx == 0 {
                            res.get_sjis_admin_bytes(
                                &board.default_name,
                                Some(title.as_str()),
                                client_info,
                                *authed_token_id,
                            )
                        } else {
                            res.get_sjis_admin_bytes(
                                &board.default_name,
                                None,
                                client_info,
                                *authed_token_id,
                            )
                        };
                        let res = if idx == 0 {
                            res.get_sjis_bytes(&board.default_name, Some(title.as_str()))
                        } else {
                            res.get_sjis_bytes(&board.default_name, None)
                        };

                        dat.append(&mut res.get_inner());
                        admin_dat.append(&mut admin_res.get_inner());
                    }

                    if board.enable_1001_message && responses.len() >= 1000 {
                        let last_modified_utc = Utc.from_utc_datetime(&last_modified_at);
                        let bytes_1001 = get_1001_sjis_bytes(
                            thread_number as i64,
                            last_modified_utc,
                            board.custom_1001_message.as_deref(),
                        )
                        .get_inner();
                        dat.extend_from_slice(&bytes_1001);
                        admin_dat.extend_from_slice(&bytes_1001);
                    }

                    // TODO: sjis to utf-8 workarounds for now
                    let admin_dat = encoding_rs::SHIFT_JIS.decode(&admin_dat).0.into_owned();
                    let dat = encoding_rs::SHIFT_JIS.decode(&dat).0.into_owned();

                    if retry(
                        &s3_client,
                        &s3_bucket_name,
                        &board.board_key,
                        thread_number,
                        admin_dat.as_bytes(),
                        true,
                    )
                    .await
                    .is_err()
                    {
                        log::error!(
                            "Failed to upload admin.dat: {}/{}",
                            board.board_key,
                            thread_number
                        );
                        continue;
                    }

                    if retry(
                        &s3_client,
                        &s3_bucket_name,
                        &board.board_key,
                        thread_number,
                        dat.as_bytes(),
                        false,
                    )
                    .await
                    .is_err()
                    {
                        log::error!(
                            "Failed to upload normal dat: {}/{}",
                            board.board_key,
                            thread_number
                        );
                        continue;
                    }

                    let client = redis::Client::open(env::var("REDIS_URL").unwrap()).unwrap();
                    client
                        .get_multiplexed_async_connection()
                        .await
                        .unwrap()
                        .send_packed_command(&redis::Cmd::del(format!(
                            "thread:{}:{}",
                            board.board_key, thread_number
                        )))
                        .await
                        .unwrap();

                    repo.update_archive_converted(id).await.unwrap();
                }
            }
        }
        "backfill-convert" => {
            let start = args[2].parse::<u64>().unwrap();
            let end = args[3].parse::<u64>().unwrap();

            // backfill-convert
            // - convert (to dat text file compressed by gzip and delete responses, and publish to S3 compatible storage)
            //   with only threads that are not converted yet because of the previous error
            let boards = repo.get_all_boards_info().await.unwrap();
            let (s3_client, s3_bucket_name) = make_s3_client();

            for board in boards {
                let threads = repo
                    .get_archived_threads(&board.board_key, start, end)
                    .await
                    .unwrap();

                log::info!(
                    "target thread count for backfill-convert: {}",
                    threads.len()
                );
                let mut backfill_dat_count = 0;
                let mut backfill_admin_dat_count = 0;

                for (title, thread_number, id) in threads {
                    let mut admin_dat = Vec::new();
                    let mut dat = Vec::new();

                    let responses = repo.get_archived_thread_responses(id).await.unwrap();
                    for (idx, (res, client_info, authed_token_id)) in responses.iter().enumerate() {
                        let admin_res = if idx == 0 {
                            res.get_sjis_admin_bytes(
                                &board.default_name,
                                Some(title.as_str()),
                                client_info,
                                *authed_token_id,
                            )
                        } else {
                            res.get_sjis_admin_bytes(
                                &board.default_name,
                                None,
                                client_info,
                                *authed_token_id,
                            )
                        };
                        let res = if idx == 0 {
                            res.get_sjis_bytes(&board.default_name, Some(title.as_str()))
                        } else {
                            res.get_sjis_bytes(&board.default_name, None)
                        };

                        dat.append(&mut res.get_inner());
                        admin_dat.append(&mut admin_res.get_inner());
                    }

                    // TODO: sjis to utf-8 workarounds for now
                    let admin_dat = encoding_rs::SHIFT_JIS.decode(&admin_dat).0.into_owned();
                    let dat = encoding_rs::SHIFT_JIS.decode(&dat).0.into_owned();

                    let admin_needs = match s3_client
                        .head_object()
                        .bucket(&s3_bucket_name)
                        .key(format!(
                            "{}/{}/{}.dat",
                            board.board_key, "admin", thread_number
                        ))
                        .send()
                        .await
                    {
                        Ok(_) => {
                            log::info!(
                                "admin.dat already exists: {}/{}",
                                board.board_key,
                                thread_number
                            );
                            false
                        }
                        Err(SdkError::ServiceError(e))
                            if matches!(e.err(), HeadObjectError::NotFound(_)) =>
                        {
                            true
                        }
                        Err(err) => {
                            log::warn!(
                                "Failed to check admin.dat existence: {}/{}, assuming upload needed: {err:?}",
                                board.board_key,
                                thread_number
                            );
                            true
                        }
                    };

                    if admin_needs {
                        backfill_admin_dat_count += 1;
                        log::info!(
                            "admin.dat needs to be uploaded: {}/{}",
                            board.board_key,
                            thread_number
                        );

                        if retry(
                            &s3_client,
                            &s3_bucket_name,
                            &board.board_key,
                            thread_number,
                            admin_dat.as_bytes(),
                            true,
                        )
                        .await
                        .is_err()
                        {
                            log::error!(
                                "Failed to upload admin.dat: {}/{}",
                                board.board_key,
                                thread_number
                            );
                            continue;
                        }
                    }

                    let dat_needs = match s3_client
                        .head_object()
                        .bucket(&s3_bucket_name)
                        .key(format!(
                            "{}/{}/{}.dat",
                            board.board_key, "dat", thread_number
                        ))
                        .send()
                        .await
                    {
                        Ok(_) => {
                            log::info!(
                                "normal.dat already exists: {}/{}",
                                board.board_key,
                                thread_number
                            );
                            false
                        }
                        Err(SdkError::ServiceError(e))
                            if matches!(e.err(), HeadObjectError::NotFound(_)) =>
                        {
                            true
                        }
                        Err(err) => {
                            log::warn!(
                                "Failed to check normal.dat existence: {}/{}, assuming upload needed: {err:?}",
                                board.board_key,
                                thread_number
                            );
                            true
                        }
                    };

                    if dat_needs {
                        backfill_dat_count += 1;
                        log::info!(
                            "normal.dat needs to be uploaded: {}/{}",
                            board.board_key,
                            thread_number
                        );

                        if retry(
                            &s3_client,
                            &s3_bucket_name,
                            &board.board_key,
                            thread_number,
                            dat.as_bytes(),
                            false,
                        )
                        .await
                        .is_err()
                        {
                            log::error!(
                                "Failed to upload normal dat: {}/{}",
                                board.board_key,
                                thread_number
                            );
                            continue;
                        }
                    }
                }

                log::info!(
                    "backfill-convert: admin: {}/dat: {} for board: {}",
                    backfill_admin_dat_count,
                    backfill_dat_count,
                    board.board_key
                );
            }
        }

        "cleanup-authed-tokens" => {
            let now = Utc::now().naive_utc();

            let pending = repo
                .delete_stale_authed_tokens(
                    StaleAuthedTokenKind::Pending,
                    now - PENDING_AUTHED_TOKEN_RETENTION,
                    CLEANUP_BATCH_SIZE,
                )
                .await
                .unwrap();
            log::info!("Deleted {} pending authed tokens", pending.len());

            let idle = repo
                .delete_stale_authed_tokens(
                    StaleAuthedTokenKind::Idle,
                    now - IDLE_AUTHED_TOKEN_RETENTION,
                    CLEANUP_BATCH_SIZE,
                )
                .await
                .unwrap();
            log::info!("Deleted {} idle authed tokens", idle.len());

            // Otherwise `eddist-cli authed-tokens recover` would resurrect them as valid.
            if is_authed_token_backup_enabled() && !idle.is_empty() {
                let (s3_client, s3_bucket_name) = make_s3_client();
                delete_authed_token_backups(&s3_client, &s3_bucket_name, &idle)
                    .await
                    .unwrap();
            }
        }
        "cleanup-response-lookup" => {
            let days_setting = repo
                .get_server_setting(KEY_AUTHOR_ID_SEARCH_DAYS)
                .await
                .unwrap();
            let oldest = *author_id_search_window(executed_time, days_setting.as_deref()).start();

            let mut deleted = 0;
            loop {
                let count = repo
                    .delete_response_lookup_before(oldest, RESPONSE_LOOKUP_DELETE_BATCH_SIZE)
                    .await
                    .unwrap();
                deleted += count;
                if count < RESPONSE_LOOKUP_DELETE_BATCH_SIZE {
                    break;
                }
            }

            log::info!("Deleted {deleted} response lookup rows before {oldest}");
        }
        job => {
            log::error!("Unknown job: {job}");
            std::process::exit(1);
        }
    }
}

async fn delete_authed_token_backups(
    s3_client: &Client,
    bucket_name: &str,
    ids: &[Uuid],
) -> anyhow::Result<()> {
    let mut failed_count = 0;
    for chunk in ids.chunks(1000) {
        let mut remaining = chunk.to_vec();

        for attempt in 1..=BACKUP_DELETE_ATTEMPTS {
            let objects = remaining
                .iter()
                .map(|id| {
                    ObjectIdentifier::builder()
                        .key(format!("{AUTHED_TOKENS_S3_PREFIX}/{id}.json"))
                        .build()
                        .unwrap()
                })
                .collect::<Vec<_>>();
            let delete = Delete::builder()
                .set_objects(Some(objects))
                .quiet(true)
                .build()
                .unwrap();

            match s3_client
                .delete_objects()
                .bucket(bucket_name)
                .delete(delete)
                .send()
                .await
            {
                Ok(output) => {
                    let mut failed_keys = HashSet::new();
                    let mut has_unidentified_error = false;
                    for e in output.errors() {
                        log::warn!(
                            "Failed to delete authed token backup {} on attempt {attempt}: {:?}",
                            e.key().unwrap_or_default(),
                            e.message()
                        );
                        if let Some(key) = e.key() {
                            failed_keys.insert(key.to_string());
                        } else {
                            has_unidentified_error = true;
                        }
                    }
                    if !has_unidentified_error {
                        remaining.retain(|id| {
                            failed_keys.contains(&format!("{AUTHED_TOKENS_S3_PREFIX}/{id}.json"))
                        });
                    }
                }
                Err(e) => log::warn!(
                    "Failed to delete authed token backups {:?} on attempt {attempt}: {e:?}",
                    remaining
                ),
            }

            if remaining.is_empty() {
                break;
            }
            if attempt < BACKUP_DELETE_ATTEMPTS {
                sleep(Duration::from_secs(1 << (attempt - 1))).await;
            }
        }

        if !remaining.is_empty() {
            failed_count += remaining.len();
            log::error!("Authed token backups still present after retries: {remaining:?}");
        }
    }

    if failed_count > 0 {
        anyhow::bail!("Failed to delete {failed_count} authed token backups after retries");
    }
    Ok(())
}

fn make_s3_client() -> (Client, String) {
    let r2_account_id = env::var("R2_ACCOUNT_ID").unwrap();
    let bucket_name = env::var("S3_BUCKET_NAME").unwrap().trim().to_string();
    let endpoint = format!("https://{}.r2.cloudflarestorage.com", r2_account_id.trim());

    let creds = Credentials::new(
        env::var("S3_ACCESS_KEY").unwrap().trim(),
        env::var("S3_ACCESS_SECRET_KEY").unwrap().trim(),
        None,
        None,
        "custom",
    );

    let config = aws_sdk_s3::Config::builder()
        .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
        .credentials_provider(creds)
        .region(Region::new("auto"))
        .endpoint_url(endpoint)
        .build();

    (Client::from_conf(config), bucket_name)
}

async fn retry(
    s3_client: &Client,
    bucket_name: &str,
    board_key: &str,
    thread_number: u64,
    content: &[u8],
    is_admin: bool,
) -> Result<(), ()> {
    let mut retry_count = -1;
    let mut retry_delay = 2;
    let mut is_err = true;

    while is_err && retry_count < 3 {
        if retry_count >= 0 {
            tokio::time::sleep(Duration::from_secs(retry_delay)).await;
        }
        let key = format!(
            "{}/{}/{}.dat",
            board_key,
            if is_admin { "admin" } else { "dat" },
            thread_number
        );
        let result = s3_client
            .put_object()
            .bucket(bucket_name)
            .key(&key)
            .body(ByteStream::from(content.to_vec()))
            .send()
            .await;
        retry_count += 1;
        retry_delay *= 2;
        match result {
            Ok(_) => {
                is_err = false;
            }
            Err(err) => log::error!(
                "Failed to upload {}/{}.dat: {err:?}, retry count: {}",
                if is_admin { "admin" } else { "normal" },
                thread_number,
                retry_count
            ),
        }
    }

    if !is_err {
        log::info!(
            "Successfully uploaded {}.dat: {}/{}, retry count: {}",
            if is_admin { "admin" } else { "normal" },
            board_key,
            thread_number,
            retry_count
        );
    }

    if is_err { Err(()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_name() {
        let cron = "0 */1 * * * *";
        let schedule = Schedule::from_str(cron).unwrap();
        for datetime in schedule.upcoming(Utc).take(10) {
            println!("{datetime}");
        }
    }
}
