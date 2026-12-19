#![allow(deprecated)]

use rand::SeedableRng;

pub async fn ambient_io() {
    let _ = std::time::Instant::now(); // methods
    let _ = std::time::SystemTime::now(); // methods
    std::thread::sleep(std::time::Duration::ZERO); // methods
    let _ = std::fs::read("file"); // methods
    let _ = std::fs::read_to_string("file"); // methods
    let _ = std::fs::write("file", b""); // methods
    let _ = std::fs::copy("from", "to"); // methods
    let _ = std::fs::create_dir("dir"); // methods
    let _ = std::fs::create_dir_all("dir"); // methods
    let _ = std::fs::remove_dir("dir"); // methods
    let _ = std::fs::remove_dir_all("dir"); // methods
    let _ = std::fs::remove_file("file"); // methods
    let _ = std::fs::rename("from", "to"); // methods
    let _ = std::fs::hard_link("from", "to"); // methods
    let _ = std::fs::read_link("file"); // methods
    let _ = std::fs::canonicalize("file"); // methods
    let _ = std::fs::metadata("file"); // methods
    let _ = std::fs::symlink_metadata("file"); // methods
    let _ = std::fs::read_dir("dir"); // methods
    let _ = std::fs::exists("file"); // methods
    let _ = std::fs::File::open("file"); // methods
    let _ = std::fs::File::create("file"); // methods
    let _ = std::fs::File::create_new("file"); // methods
    let _ = std::fs::File::options(); // methods
    let _ = std::fs::OpenOptions::new(); // methods
    let _ = std::fs::DirBuilder::new(); // methods
    let path = std::path::Path::new("file");
    let _ = path.exists(); // methods
    let _ = path.try_exists(); // methods
    let _ = path.is_file(); // methods
    let _ = path.is_dir(); // methods
    let _ = path.is_symlink(); // methods
    let _ = path.metadata(); // methods
    let _ = path.symlink_metadata(); // methods
    let _ = path.read_link(); // methods
    let _ = path.read_dir(); // methods
    let _ = path.canonicalize(); // methods
    let _ = std::net::TcpStream::connect("localhost:80"); // methods
    let address = ([127, 0, 0, 1], 80).into();
    let _ = std::net::TcpStream::connect_timeout(&address, std::time::Duration::ZERO); // methods
    let _ = std::net::TcpListener::bind("localhost:80"); // methods
    let _ = std::net::UdpSocket::bind("localhost:80"); // methods
    let _ = std::net::ToSocketAddrs::to_socket_addrs("localhost:80"); // methods
    tokio::time::sleep(std::time::Duration::ZERO).await; // methods
    let _ = tokio::fs::read("file").await; // methods
    let _ = tokio::net::TcpStream::connect("localhost:80").await; // methods
    drop(tokio::spawn(async {})); // methods
    let _ = tokio::sync::oneshot::channel::<()>(); // methods
    let _ = rand08::thread_rng(); // methods
    let _ = rand08::random::<u8>(); // methods
    let _ = <rand08::rngs::StdRng as rand08::SeedableRng>::from_entropy(); // methods
    let _ = rand::thread_rng(); // methods
    let mut rng = rand::rng(); // methods
    let _ = rng.reseed(); // methods
    let _ = rand::random::<u8>(); // methods
    let _ = rand::random_iter::<u8>(); // methods
    let _ = rand::random_range(0..2); // methods
    let _ = rand::random_bool(0.5); // methods
    let _ = rand::random_ratio(1, 2); // methods
    rand::fill(&mut [0u8; 4]); // methods
    let _ = rand::rngs::StdRng::from_os_rng(); // methods
    let _ = rand::rngs::StdRng::try_from_os_rng(); // methods
    let mut rng = rand010::rng(); // methods
    let _ = rng.reseed(); // methods
    let _ = rand010::make_rng::<rand010::rngs::StdRng>(); // methods
    let _ = rand010::random::<u8>(); // methods
    let _ = rand010::random_iter::<u8>(); // methods
    let _ = rand010::random_range(0..2); // methods
    let _ = rand010::random_bool(0.5); // methods
    let _ = rand010::random_ratio(1, 2); // methods
    rand010::fill(&mut [0u8; 4]); // methods
    let _ = getrandom02::getrandom(&mut [0; 4]); // methods
    let _ = getrandom::fill(&mut [0; 4]); // methods
    let _ = getrandom::fill_uninit(&mut [std::mem::MaybeUninit::uninit(); 4]); // methods
    let _ = getrandom::u32(); // methods
    let _ = getrandom::u64(); // methods
    let _ = reqwest::get("https://example.com").await; // methods
    let _ = reqwest::blocking::get("https://example.com"); // methods
    let _ = reqwest::Client::new(); // methods
    let _ = reqwest::Client::builder(); // methods
    let reqwest = reqwest::ClientBuilder::new(); // methods
    let _ = reqwest.build(); // methods
    let _ = reqwest::blocking::Client::new(); // methods
    let _ = reqwest::blocking::Client::builder(); // methods
    let blocking = reqwest::blocking::ClientBuilder::new(); // methods
    let _ = blocking.build(); // methods
    let _ = hyper014::Client::new(); // methods
    let _ = hyper014::Client::builder(); // methods
    let _ = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new()); // methods
    let _ = hyper_util::client::legacy::Builder::new(hyper_util::rt::TokioExecutor::new()); // methods
    let _ = hyper_util::client::legacy::connect::HttpConnector::new(); // methods
}

pub async fn hyper_clients<T>(io: impl Fn() -> T)
where
    T: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    use hyper::client::conn::{http1, http2};
    use hyper_util::rt::TokioExecutor;

    let _ = http1::handshake::<_, reqwest::Body>(io()).await; // methods
    let http1 = http1::Builder::new(); // methods
    let _ = http1.handshake::<_, reqwest::Body>(io()).await; // methods
    let _ = http2::handshake::<_, _, reqwest::Body>(TokioExecutor::new(), io()).await; // methods
    let http2 = http2::Builder::new(TokioExecutor::new()); // methods
    let _ = http2.handshake::<_, reqwest::Body>(io()).await; // methods
}

pub async fn hyper014_clients(io: impl Fn() -> tokio::net::TcpStream) {
    let _ = hyper014::client::conn::handshake(io()).await; // methods
    let builder = hyper014::client::conn::Builder::new(); // methods
    let _ = builder.handshake::<_, hyper014::Body>(io()).await; // methods
}

pub fn more_std_file_operations(
    permissions: std::fs::Permissions,
    options: &std::fs::OpenOptions, // types
    builder: &std::fs::DirBuilder,  // types
) {
    let _ = std::fs::set_permissions("file", permissions); // methods
    let _ = options.open("file"); // methods
    let _ = builder.create("dir"); // methods
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink("from", "to"); // methods
}

pub struct AmbientTypes {
    pub instant: std::time::Instant,                        // types
    pub time: std::time::SystemTime,                        // types
    pub file: std::fs::File,                                // types
    pub read_dir: std::fs::ReadDir,                         // types
    pub dir_entry: std::fs::DirEntry,                       // types
    pub tcp_stream: std::net::TcpStream,                    // types
    pub tcp_listener: std::net::TcpListener,                // types
    pub socket: std::net::UdpSocket,                        // types
    pub runtime: tokio::runtime::Runtime,                   // types
    pub tokio_file: tokio::fs::File,                        // types
    pub tokio_socket: tokio::net::TcpStream,                // types
    pub rng: rand::rngs::ThreadRng,                         // types
    pub client: reqwest::Client,                            // types
    pub client_builder: reqwest::ClientBuilder,             // types
    pub blocking_client: reqwest::blocking::Client,         // types
    pub blocking_builder: reqwest::blocking::ClientBuilder, // types
}
