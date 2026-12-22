use std::sync::OnceLock;

use anyhow::{Result, anyhow, bail};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::json;

use crate::{
    LoginError,
    api_client::{
        ApiClient, SharingId, SortBy,
        immich_client::dto::{
            AlbumResponseDto, AssetResponseDto, ExifResponseDto, GetAlbumInfoResponseDto,
            GetAssetInfoResponseDto, GetServerVersionResponseDto, SearchAssetResponseDto,
            SearchAssetsResponseDto, SharedLinkResponseDto,
        },
    },
    cli::SourceSize,
    http::{HttpClient, HttpResponse, Query, Url, read_response},
    metadata::{Location, Metadata},
};

pub struct ImmichApiClient<'a, H> {
    http_client: &'a H,
    api_url: Url,
    sharing_id: SharingId,
    password: &'a Option<String>,
}

impl<H: HttpClient> ApiClient for ImmichApiClient<'_, H> {
    type Photo = AssetResponseDto;

    fn is_logged_in(&self) -> bool {
        false
    }

    fn login(&self) -> Result<(), LoginError> {
        let server_version = self.get_server_version().map_err(LoginError)?;
        if !server_version.is_supported() {
            return Err(LoginError(anyhow!(
                "Immich server version 2.x.x, 3.0.2 or higher is required."
            )));
        }
        /* Immich does not need logging in. Check if the shared link is pointing to an album,
         * and if not, return LoginError so the app terminates. */
        self.get_my_shared_link_album().map_err(LoginError)?;
        Ok(())
    }

    fn get_photo_metadata(&self, sort_by: SortBy) -> Result<Vec<Self::Photo>> {
        let AlbumResponseDto { id, .. } = self.get_my_shared_link_album()?;
        let server_version = self.get_server_version()?;
        let mut assets = if server_version.major >= 3 {
            self.get_photo_metadata_v3(&id)
        } else {
            debug_assert_eq!(server_version.major, 2);
            self.get_photo_metadata_v2(&id)
        }?;
        Self::sort_assets(&mut assets, sort_by);
        Ok(assets)
    }

    fn get_exif(&self, Self::Photo { id, .. }: &Self::Photo) -> Result<impl Metadata> {
        let url = Url::parse(&format!("{}/assets/{id}", self.api_url))?;
        let response = self
            .http_client
            .get(url.as_str(), &[("key", &self.sharing_id)])?;
        read_response(response, HttpResponse::json::<GetAssetInfoResponseDto>)
    }

    fn get_photo_bytes(
        &self,
        Self::Photo { id, thumbhash, .. }: &Self::Photo,
        _: SourceSize,
    ) -> Result<Bytes> {
        let url = Url::parse(&format!("{}/assets/{id}/thumbnail", self.api_url))?;
        let response = self.http_client.get(
            url.as_str(),
            &[
                ("key", &self.sharing_id),
                ("size", "preview"),
                ("c", thumbhash),
            ],
        )?;
        read_response(response, HttpResponse::bytes)
    }
}

impl<H: HttpClient> ImmichApiClient<'_, H> {
    fn get_server_version(&self) -> Result<GetServerVersionResponseDto> {
        let url = Url::parse(&format!("{}/server/version", self.api_url))?;
        let response = self.http_client.get(url.as_str(), &[])?;
        read_response(response, HttpResponse::json)
    }

    fn get_my_shared_link_album(&self) -> Result<AlbumResponseDto> {
        let response = if let Some(password) = self.password {
            let url = Url::parse(&format!("{}/shared-links/login", self.api_url))?;
            self.http_client.post(
                url.as_str(),
                &[("password", password)],
                Query(&[("key", &self.sharing_id)]),
                None,
            )
        } else {
            let url = Url::parse(&format!("{}/shared-links/me", self.api_url))?;
            self.http_client
                .get(url.as_str(), &[("key", &self.sharing_id)])
        }?;
        read_response(response, |r| Ok(r.json::<SharedLinkResponseDto>()?.album))
    }

    fn get_photo_metadata_v2(&self, id: &str) -> Result<Vec<AssetResponseDto>> {
        let url = Url::parse(&format!("{}/albums/{id}", self.api_url))?;
        let response = self
            .http_client
            .get(url.as_str(), &[("key", &self.sharing_id)])?;
        read_response(response, |r| {
            Ok(r.json::<GetAlbumInfoResponseDto>()?.assets)
        })
    }

    fn get_photo_metadata_v3(&self, id: &str) -> Result<Vec<AssetResponseDto>> {
        /* The POST /search/metadata endpoint is paginated. Without an explicit size it returns
         * just the first page of assets, so we loop over all pages to fetch the whole album. */
        const PAGE_SIZE: u32 = 1000;
        let url = Url::parse(&format!("{}/search/metadata", self.api_url))?;
        let mut assets = Vec::new();
        let mut page: u32 = 1;
        loop {
            let response = self.http_client.post_json(
                url.as_str(),
                &[("key", self.sharing_id.as_str())],
                &json!({"albumIds": [id], "page": page, "size": PAGE_SIZE}),
            )?;
            let SearchAssetResponseDto { items, next_page } = read_response(response, |r| {
                Ok(r.json::<SearchAssetsResponseDto>()?.assets)
            })?;
            let is_last_page = next_page.is_none();
            assets.extend(items);
            if is_last_page {
                break;
            }
            page += 1;
        }
        Ok(assets)
    }

    fn sort_assets(assets: &mut [AssetResponseDto], sort_by: SortBy) {
        if let SortBy::TakenTime = sort_by {
            assets.sort_by_key(|a| a.local_date_time);
        } else {
            assets.sort_by(|a, b| a.original_file_name.cmp(&b.original_file_name));
        }
    }
}

impl<'a, H> ImmichApiClient<'a, H> {
    pub fn build(http_client: &'a H, share_link: &Url) -> Result<Self> {
        let (api_url, sharing_id) = parse_share_link(share_link)?;
        Ok(Self {
            http_client,
            api_url,
            sharing_id,
            password: &None,
        })
    }

    pub fn with_password(mut self, password: &'a Option<String>) -> Self {
        self.password = password;
        self
    }
}

impl Metadata for GetAssetInfoResponseDto {
    fn date(&self) -> DateTime<Utc> {
        self.local_date_time
    }

    fn location(&self) -> Location {
        let ExifResponseDto { city, country, .. } = &self.exif_info;
        Location::new(city.clone(), country.clone())
    }
}

/// Returns Immich API URL and sharing id extracted from an album share link
fn parse_share_link(share_link: &Url) -> Result<(Url, SharingId)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(https?://.+)/share/([^/]+)/?$").unwrap());
    let Some(captures) = re.captures(share_link.as_str()) else {
        bail!("Invalid share link: {}", share_link)
    };
    let api_url = Url::parse(&format!("{}/api", &captures[1]))?;
    Ok((api_url, SharingId(captures[2].to_owned())))
}

impl GetServerVersionResponseDto {
    const V300: Self = Self {
        major: 3,
        minor: 0,
        patch: 0,
    };

    const V301: Self = Self {
        patch: 1,
        ..Self::V300
    };

    fn is_supported(&self) -> bool {
        self.major == 2
            || (self.major == 3 && self != &Self::V300 && self != &Self::V301)
            || self.major > 3
    }
}

mod dto {
    use chrono::{DateTime, Utc};
    use serde::Deserialize;

    #[derive(Debug, Deserialize, Eq, PartialEq)]
    pub struct GetServerVersionResponseDto {
        pub major: u32,
        pub minor: u32,
        pub patch: u32,
    }

    #[derive(Debug, Deserialize)]
    pub struct SharedLinkResponseDto {
        pub album: AlbumResponseDto,
    }

    #[derive(Debug, Deserialize)]
    pub struct AlbumResponseDto {
        pub id: String,
    }

    /// Immich API v2.x.x returns assets from GET /albums/{id} endpoint
    #[derive(Debug, Deserialize)]
    pub struct GetAlbumInfoResponseDto {
        pub assets: Vec<AssetResponseDto>,
    }

    /// Immich API > v3.0.2 returns assets from POST /search/metadata endpoint
    #[derive(Debug, Deserialize)]
    pub struct SearchAssetsResponseDto {
        pub assets: SearchAssetResponseDto,
    }

    #[derive(Debug, Deserialize)]
    pub struct SearchAssetResponseDto {
        pub items: Vec<AssetResponseDto>,
        /// Index of the next page, or `None` on the last page. Used to paginate through the album.
        #[serde(default)]
        pub next_page: Option<u32>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct AssetResponseDto {
        pub id: String,
        /// Used for sorting by file name
        pub original_file_name: String,
        /// Time adjusted to time-zone where the photo has been taken, used for sorting by taken
        /// date
        pub local_date_time: DateTime<Utc>,
        pub thumbhash: String,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct GetAssetInfoResponseDto {
        /// Time adjusted to time-zone where the photo has been taken, used for displaying on-screen
        /// info
        pub local_date_time: DateTime<Utc>,
        pub exif_info: ExifResponseDto,
    }

    #[derive(Debug, Deserialize)]
    pub struct ExifResponseDto {
        pub city: Option<String>,
        pub country: Option<String>,
    }
}

#[cfg(test)]
mod tests {
    use super::dto::*;
    use super::*;
    use crate::{
        cli::SourceSize,
        http::{Bytes, MockHttpResponse, StatusCode, Url},
        test_helpers::{MockHttpClient, new_json_response, new_ok_response},
    };

    #[test]
    fn parse_share_link_is_ok_for_valid_link() {
        test_case(
            "http://test.immich.addr:2283/share/fake-Sharing-Id",
            "http://test.immich.addr:2283/api",
        );
        test_case(
            "https://test.immich.addr/fake-path/share/fake-Sharing-Id",
            "https://test.immich.addr/fake-path/api",
        );

        fn test_case(share_link: &str, expected_api_url: &str) {
            let link = Url::parse(share_link).unwrap();

            let result = parse_share_link(&link);

            assert!(result.is_ok());
            let (api_url, sharing_id) = result.unwrap();
            assert_eq!(api_url.as_str(), expected_api_url);
            assert_eq!(sharing_id.0, "fake-Sharing-Id");
        }
    }

    #[test]
    fn login_password_param_is_sent_unquoted() {
        const PASSWORD: &str = "P455w0rd";
        const SHARE_LINK: &str = "http://test.immich.addr:2283/share/fake-Sharing-Id";
        let mut http_client = MockHttpClient::new();
        http_client
            .expect_get()
            .withf(|url, _| url == "http://test.immich.addr:2283/api/server/version")
            .return_once(|_, _| {
                Ok(new_json_response(GetServerVersionResponseDto {
                    major: 2,
                    minor: 7,
                    patch: 5,
                }))
            });
        http_client
            .expect_post()
            .withf(|url, form, query, _| {
                url == "http://test.immich.addr:2283/api/shared-links/login"
                    && form == [("password", PASSWORD)]
                    && query.0 == [("key", "fake-Sharing-Id")]
            })
            .return_once(|_, _, _, _| {
                Ok(new_json_response(SharedLinkResponseDto {
                    album: AlbumResponseDto {
                        id: "fake-album-id".to_string(),
                    },
                }))
            });

        let password = Some(PASSWORD.to_owned());
        let client = ImmichApiClient::build(&http_client, &Url::parse(SHARE_LINK).unwrap())
            .unwrap()
            .with_password(&password);

        assert!(client.login().is_ok());
        http_client.checkpoint();
    }

    #[test]
    fn metadata_location_returns_city_and_country() {
        let photo = GetAssetInfoResponseDto {
            local_date_time: "2025-01-01T00:00:00Z".parse().unwrap(),
            exif_info: ExifResponseDto {
                city: Some("Copenhagen".to_string()),
                country: Some("Denmark".to_string()),
            },
        };

        let result = photo.location();

        assert_eq!(result.area, Some("Copenhagen".to_string()));
        assert_eq!(result.country, Some("Denmark".to_string()));
    }

    #[test]
    fn metadata_location_is_empty_when_exif_is_missing() {
        let photo = GetAssetInfoResponseDto {
            local_date_time: "2025-01-01T00:00:00Z".parse().unwrap(),
            exif_info: ExifResponseDto {
                city: None,
                country: None,
            },
        };

        let result = photo.location();

        assert_eq!(result.area, None);
        assert_eq!(result.country, None);
    }

    #[test]
    fn sort_assets_taken_time_orders_ascending_by_local_date_time() {
        let mut assets = vec![
            asset("c", "2025-01-03T00:00:00Z", "c"),
            asset("a", "2025-01-01T00:00:00Z", "a"),
            asset("b", "2025-01-02T00:00:00Z", "b"),
        ];

        ImmichApiClient::<MockHttpClient>::sort_assets(&mut assets, SortBy::TakenTime);

        assert_eq!(
            assets.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
    }

    #[test]
    fn sort_assets_file_name_orders_ascending_by_original_file_name() {
        let mut assets = vec![
            asset("c", "2025-01-01T00:00:00Z", "c"),
            asset("a", "2025-01-01T00:00:00Z", "a"),
            asset("b", "2025-01-01T00:00:00Z", "b"),
        ];

        ImmichApiClient::<MockHttpClient>::sort_assets(&mut assets, SortBy::FileName);

        assert_eq!(
            assets
                .iter()
                .map(|a| a.original_file_name.as_str())
                .collect::<Vec<_>>(),
            vec!["a.jpg", "b.jpg", "c.jpg"]
        );
    }

    #[test]
    fn immich_v2xx_and_greater_than_v301_is_supported() {
        assert!(
            GetServerVersionResponseDto {
                major: 2,
                minor: 7,
                patch: 5
            }
            .is_supported()
        );
        assert!(
            GetServerVersionResponseDto {
                major: 3,
                minor: 0,
                patch: 2
            }
            .is_supported()
        );
        assert!(
            GetServerVersionResponseDto {
                major: 3,
                minor: 0,
                patch: 3
            }
            .is_supported()
        );
        assert!(
            GetServerVersionResponseDto {
                major: 4,
                minor: 0,
                patch: 0
            }
            .is_supported()
        );
    }

    #[test]
    fn immich_v1xx_v300_and_v301_is_not_supported() {
        assert!(
            !GetServerVersionResponseDto {
                major: 1,
                minor: 2,
                patch: 3
            }
            .is_supported()
        );
        assert!(!GetServerVersionResponseDto::V300.is_supported());
        assert!(!GetServerVersionResponseDto::V301.is_supported());
    }

    #[test]
    fn get_photo_metadata_v3_follows_all_pages() {
        const SHARE_LINK: &str = "https://test.immich.addr/share/fake-Sharing-Id";
        const EXPECTED_API_URL: &str = "https://test.immich.addr/api/search/metadata";
        const ALBUM_ID: &str = "fake-album-id";

        let mut client_mock = MockHttpClient::new();
        // First page announces a second page -> client must request it.
        client_mock
            .expect_post_json()
            .withf(|url, query, json| {
                url == EXPECTED_API_URL
                    && *query == [("key", "fake-Sharing-Id")]
                    && json["albumIds"] == serde_json::json!([ALBUM_ID])
                    && json["page"] == 1
            })
            .times(1)
            .return_once(|_, _, _| {
                Ok(page_response(
                    vec![
                        asset("a", "2025-01-01T00:00:00Z", "a-thumb"),
                        asset("b", "2025-01-01T00:00:00Z", "b-thumb"),
                    ],
                    Some(2),
                ))
            });
        // Second page is the last one -> client must stop.
        client_mock
            .expect_post_json()
            .withf(|url, query, json| {
                url == EXPECTED_API_URL
                    && *query == [("key", "fake-Sharing-Id")]
                    && json["albumIds"] == serde_json::json!([ALBUM_ID])
                    && json["page"] == 2
            })
            .times(1)
            .return_once(|_, _, _| {
                Ok(page_response(
                    vec![asset("c", "2025-01-01T00:00:00Z", "c-thumb")],
                    None,
                ))
            });

        let client = ImmichApiClient::build(&client_mock, &Url::parse(SHARE_LINK).unwrap())
            .unwrap()
            .with_password(&None);

        let assets = client.get_photo_metadata_v3(ALBUM_ID).unwrap();

        assert_eq!(
            assets.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
        client_mock.checkpoint();
    }

    #[test]
    fn get_photo_metadata_v2_fetches_assets_from_albums_endpoint() {
        const SHARE_LINK: &str = "http://test.immich.addr:2283/share/fake-Sharing-Id";
        const ALBUM_ID: &str = "fake-album-id";
        let mut http_client = MockHttpClient::new();
        http_client
            .expect_get()
            .withf(|url, query| {
                url == "http://test.immich.addr:2283/api/albums/fake-album-id"
                    && *query == [("key", "fake-Sharing-Id")]
            })
            .return_once(|_, _| {
                Ok(new_json_response(GetAlbumInfoResponseDto {
                    assets: vec![
                        asset("a", "2025-01-01T00:00:00Z", "a-thumb"),
                        asset("b", "2025-01-01T00:00:00Z", "b-thumb"),
                    ],
                }))
            });

        let client = ImmichApiClient::build(&http_client, &Url::parse(SHARE_LINK).unwrap())
            .unwrap()
            .with_password(&None);

        let assets = client.get_photo_metadata_v2(ALBUM_ID).unwrap();

        assert_eq!(
            assets.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        http_client.checkpoint();
    }

    #[test]
    fn get_exif_fetches_asset_info_by_id() {
        const SHARE_LINK: &str = "http://test.immich.addr:2283/share/fake-Sharing-Id";
        const PHOTO_ID: &str = "fake-asset-id";
        let mut http_client = MockHttpClient::new();
        http_client
            .expect_get()
            .withf(|url, query| {
                url == "http://test.immich.addr:2283/api/assets/fake-asset-id"
                    && *query == [("key", "fake-Sharing-Id")]
            })
            .return_once(|_, _| {
                Ok(new_json_response(GetAssetInfoResponseDto {
                    local_date_time: "2025-01-01T00:00:00Z".parse().unwrap(),
                    exif_info: ExifResponseDto {
                        city: Some("Copenhagen".to_string()),
                        country: Some("Denmark".to_string()),
                    },
                }))
            });

        let client = ImmichApiClient::build(&http_client, &Url::parse(SHARE_LINK).unwrap())
            .unwrap()
            .with_password(&None);
        let photo = asset(
            PHOTO_ID,
            "2025-01-01T00:00:00Z",
            &format!("{PHOTO_ID}-thumb"),
        );

        let (date, location) = {
            let metadata = client.get_exif(&photo).unwrap();
            (metadata.date(), metadata.location())
        };

        assert_eq!(
            date,
            "2025-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(location.area, Some("Copenhagen".to_string()));
        http_client.checkpoint();
    }

    #[test]
    fn get_photo_bytes_fetches_preview_thumbnail() {
        const SHARE_LINK: &str = "http://test.immich.addr:2283/share/fake-Sharing-Id";
        const PHOTO_ID: &str = "fake-asset-id";
        const THUMBHASH: &str = "fake-thumbhash";
        let mut http_client = MockHttpClient::new();
        http_client
            .expect_get()
            .withf(|url, query| {
                url == "http://test.immich.addr:2283/api/assets/fake-asset-id/thumbnail"
                    && *query
                        == [
                            ("key", "fake-Sharing-Id"),
                            ("size", "preview"),
                            ("c", THUMBHASH),
                        ]
            })
            .return_once(|_, _| {
                let mut response = new_ok_response();
                response
                    .expect_bytes()
                    .return_once(|| Ok(Bytes::from_static(b"fake-photo-bytes")));
                Ok(response)
            });

        let client = ImmichApiClient::build(&http_client, &Url::parse(SHARE_LINK).unwrap())
            .unwrap()
            .with_password(&None);
        let photo = asset(PHOTO_ID, "2025-01-01T00:00:00Z", THUMBHASH);

        let bytes = client.get_photo_bytes(&photo, SourceSize::L).unwrap();

        assert_eq!(bytes, Bytes::from_static(b"fake-photo-bytes"));
        http_client.checkpoint();
    }

    fn asset(id: &str, local_date_time: &str, thumbhash: &str) -> AssetResponseDto {
        AssetResponseDto {
            id: id.to_string(),
            original_file_name: format!("{id}.jpg"),
            local_date_time: local_date_time.parse().unwrap(),
            thumbhash: thumbhash.to_string(),
        }
    }

    fn page_response(items: Vec<AssetResponseDto>, next_page: Option<u32>) -> MockHttpResponse {
        let mut response = MockHttpResponse::new();
        response.expect_status().return_const(StatusCode::OK);
        response
            .expect_json::<SearchAssetsResponseDto>()
            .return_once(move || {
                Ok(SearchAssetsResponseDto {
                    assets: SearchAssetResponseDto { items, next_page },
                })
            });
        response
    }
}
