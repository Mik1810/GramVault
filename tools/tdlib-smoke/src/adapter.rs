use gramvault_telegram::client::{Client, Options};
use gramvault_telegram::requests::{Error, Request};
use gramvault_telegram::updates::{Observation, ObservationSink};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

// Only for the unauthenticated smoke: no catalog exists and no account is opened.
struct SmokeSink(Arc<AtomicU64>);
impl ObservationSink for SmokeSink {
    fn commit(&mut self, _: &Observation) -> Result<(), Error> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "@type")]
enum Version {
    #[serde(rename = "optionValueString")]
    String { value: String },
}

pub fn run() -> Result<(), Error> {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    if args.len() != 1 {
        return Err(Error::InvalidRequest);
    }
    let path = std::path::PathBuf::from(&args[0]);
    tokio::runtime::Builder::new_current_thread().enable_time().build()
        .map_err(|_| Error::Native)?.block_on(async move {
            let committed = Arc::new(AtomicU64::new(0));
            let (client, mut updates) = Client::open(path, Options::default(), SmokeSink(committed.clone())).await?;
            let consumer = tokio::spawn(async move {
                let mut closed = false;
                while let Some(update) = updates.recv().await { closed |= update.is_closed(); }
                closed
            });
            let response = client.request(Request::new(serde_json::json!({"@type":"getOption","name":"version"}))?, Duration::from_secs(30)).await;
            let shutdown = client.shutdown().await;
            let closed = consumer.await.map_err(|_| Error::Native)?;
            shutdown?;
            let Version::String { value } = response?.decode()?;
            if value.is_empty() || !closed { return Err(Error::InvalidEnvelope); }
            println!("{}", serde_json::json!({"status":"ok","adapter":true,"version":value,"closed":closed,"observations_committed":committed.load(Ordering::Relaxed)}));
            Ok(())
        })
}
