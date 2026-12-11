use super::Store;
use super::atomic;
use crate::error::AppError;
use crate::layout::OBJECTS_DIR;
use crate::meta::BucketMeta;

impl Store {
    pub async fn put_bucket(&self, bucket: &str, meta: &BucketMeta) -> Result<(), AppError> {
        // bucket_meta_path가 valid_bucket 검증을 포함(경로 저작 전 Err).
        let path = self.layout.bucket_meta_path(bucket)?;
        atomic::write_atomic(&path, &serde_json::to_vec(meta).unwrap())
            .await
            .map_err(AppError::Internal)?;
        Ok(())
    }

    pub async fn get_bucket(&self, bucket: &str) -> Result<BucketMeta, AppError> {
        let path = self.layout.bucket_meta_path(bucket)?;
        let raw = tokio::fs::read(&path).await.map_err(AppError::from_read)?;
        serde_json::from_slice(&raw).map_err(AppError::corrupt)
    }

    /// `.bucket.json`을 보유한 최상위 디렉터리를 버킷으로 열거(정렬).
    pub async fn list_buckets(&self) -> Result<Vec<(String, BucketMeta)>, AppError> {
        // 데이터 루트는 기동 때 만들어진다(`http::build_state`) — 읽지 못하면(없어진 경우 포함) 빈 목록이
        // 아니라 오류다. 빈 목록으로 접으면 마운트가 빠진 볼륨이 "버킷 0개"로 보인다.
        let mut rd = tokio::fs::read_dir(self.layout.root())
            .await
            .map_err(AppError::Internal)?;
        let mut out: Vec<(String, BucketMeta)> = Vec::new();
        while let Some(e) = rd.next_entry().await.map_err(AppError::Internal)? {
            if !e.file_type().await.map_err(AppError::Internal)?.is_dir() {
                continue;
            }
            let name = e.file_name();
            let name = name.to_string_lossy().to_string();
            if name == OBJECTS_DIR {
                continue;
            }
            match self.get_bucket(&name).await {
                Ok(bm) => out.push((name, bm)),
                // `.bucket.json`이 없거나 버킷 이름이 아닌 디렉터리(예약명·규칙 밖 이름)는 버킷이 아니다.
                Err(AppError::NotFound | AppError::BadRequest(_)) => {}
                // 읽지 못한 버킷을 빼고 200을 내면 부분 목록이 완전한 목록처럼 보인다.
                Err(e) => return Err(e),
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}
