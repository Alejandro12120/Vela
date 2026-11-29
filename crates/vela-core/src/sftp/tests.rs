use super::*;

pub(crate) async fn server(
    mut respond: impl FnMut(u8, &[u8]) -> (u8, Vec<u8>) + Send + 'static,
) -> Sftp {
    let (client, mut server) = tokio::io::duplex(256 * 1024);
    tokio::spawn(async move {
        assert_eq!(server.read_u32().await.unwrap(), 5);
        assert_eq!(server.read_u8().await.unwrap(), 1); // INIT
        assert_eq!(server.read_u32().await.unwrap(), 3);
        server
            .write_all(&[0, 0, 0, 5, 2, 0, 0, 0, 3])
            .await
            .unwrap(); // VERSION
        while let Ok(length) = server.read_u32().await {
            let kind = server.read_u8().await.unwrap();
            let id = server.read_u32().await.unwrap();
            let mut request = vec![0; length as usize - 5];
            server.read_exact(&mut request).await.unwrap();
            let (kind, response) = respond(kind, &request);
            server.write_u32(5 + response.len() as u32).await.unwrap();
            server.write_u8(kind).await.unwrap();
            server.write_u32(id).await.unwrap();
            server.write_all(&response).await.unwrap();
        }
    });
    let (reader, writer) = tokio::io::split(client);
    Sftp::new(
        writer,
        reader,
        SftpOptions::default().flush_interval(Duration::ZERO),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn staged_read_requests_at_most_one_byte_past_budget() {
    for reserve in [
        PIPELINE_THRESHOLD + 17,
        (PIPELINE_WIDTH * BULK_CHUNK_SIZE) as u64 + 17,
    ] {
        for extra in [0, 32 * 1024] {
            let size = reserve + extra;
            let sftp = server(move |kind, request| match kind {
                3 => (102, vec![0, 0, 0, 1, 0]), // OPEN -> HANDLE
                4 => (101, vec![0; 12]),         // CLOSE -> STATUS (OK)
                5 => {
                    let offset = u64::from_be_bytes(request[5..13].try_into().unwrap());
                    let count = u32::from_be_bytes(request[13..17].try_into().unwrap());
                    assert!(offset + u64::from(count) <= reserve + 1);
                    let count = size.saturating_sub(offset).min(count.into()) as u32;
                    if count == 0 {
                        (101, vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]) // EOF
                    } else {
                        let mut data = count.to_be_bytes().to_vec();
                        data.resize(4 + count as usize, b'a');
                        (103, data)
                    }
                }
                _ => panic!("unexpected SFTP request {kind}"),
            })
            .await;
            let destination = tempfile::tempfile().unwrap();
            let mut output = fs::File::from_std(destination.try_clone().unwrap());
            let start = 31;
            let limit = start + reserve;
            let result = timeout(
                Duration::from_secs(5),
                read_staged(
                    sftp.open("source").await.unwrap(),
                    &mut output,
                    &|_| {},
                    &AtomicBool::new(false),
                    Some((start, limit)),
                ),
            )
            .await
            .unwrap();
            if extra == 0 {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(Error::SizeLimit(bytes)) if bytes == limit + 1));
            }
            output.flush().await.unwrap();
            assert_eq!(destination.metadata().unwrap().len(), reserve);
            sftp.close().await.unwrap();
        }
    }
}
