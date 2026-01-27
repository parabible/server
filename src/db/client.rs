use clickhouse::Client;

use crate::config::CONFIG;

pub fn create_client() -> Client {
    Client::default()
        .with_url(&CONFIG.clickhouse_url)
        .with_user(&CONFIG.clickhouse_user)
        .with_password(&CONFIG.clickhouse_password)
        .with_database(&CONFIG.clickhouse_db)
}
