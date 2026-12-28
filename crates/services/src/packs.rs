//! 从贴纸平台的链接下载整个贴纸包，用的都是各平台免登录的接口。

use std::io::Write;
use std::sync::atomic::AtomicBool;

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use tsm_core::i18n::{Lang, lang};
use tsm_core::tr;

use crate::links::{Place, Step, clean_name, extension_for, in_parallel, number, param};
use crate::net;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pack {
    LineSticker(String),
    LineEmoji(String),
    Qq(String),
    /// B 站装扮或表情包
    Bilibili(String),
    /// B 站收藏集；没写卡池时取全部卡池
    BilibiliCards {
        act: String,
        lottery: Option<String>,
    },
    StickerLy(String),
    SevenTvEmote(String),
    SevenTvSet(String),
    /// 7TV 用户正在使用的合集
    SevenTvUser(String),
    Signal {
        id: String,
        key: String,
    },
    /// signalstickers.org 的页面，密钥要到它的目录里查
    SignalCatalog(String),
}

fn digits(text: &str) -> Option<String> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.to_owned())
}

fn hex(text: &str, length: usize) -> Option<String> {
    (text.len() == length && text.bytes().all(|b| b.is_ascii_hexdigit())).then(|| text.to_ascii_lowercase())
}

fn word(text: &str) -> Option<String> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| text.to_owned())
}

/// 认出贴纸包的链接；不是贴纸包时返回 None
pub(crate) fn recognize(host: &str, path: &str, query: &str, fragment: &str) -> Option<Pack> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let after = |name: &str| parts.windows(2).find(|w| w[0] == name).map(|w| w[1]);
    let value = |names: &[&str]| names.iter().find_map(|n| param(query, n));
    match host {
        "store.line.me" | "line.me" => {
            let id = ["product", "detail", "sticker"].iter().find_map(|n| after(n)).or_else(|| value(&["id"]))?;
            hex(id, 24).map(Pack::LineEmoji).or_else(|| digits(id).map(Pack::LineSticker))
        }
        "sticker.ly" => after("s").and_then(word).map(Pack::StickerLy),
        "7tv.app" | "old.7tv.app" => {
            let emote = after("emotes").and_then(word).map(Pack::SevenTvEmote);
            let set = || after("emote-sets").and_then(word).map(Pack::SevenTvSet);
            emote.or_else(set).or_else(|| after("users").and_then(word).map(Pack::SevenTvUser))
        }
        "signalstickers.org" | "signalstickers.com" => hex(after("pack")?, 32).map(Pack::SignalCatalog),
        "signal.art" => {
            let part = |name| param(fragment, name).or_else(|| param(query, name));
            Some(Pack::Signal { id: hex(part("pack_id")?, 32)?, key: hex(part("pack_key")?, 64)? })
        }
        "bilibili.com" if path.starts_with("/h5/mall/") || param(query, "type") == Some("suit") => {
            if let Some(act) = value(&["act_id"]).and_then(digits) {
                return Some(Pack::BilibiliCards { act, lottery: value(&["lottery_id"]).and_then(digits) });
            }
            value(&["id", "item_id"]).and_then(digits).map(Pack::Bilibili)
        }
        _ if host.ends_with("vip.qq.com") && path.contains("/parcel/") => number(parts.last()?).map(Pack::Qq),
        _ if host.ends_with("vip.qq.com") && (path.contains("emo") || path.contains("face")) => {
            value(&["id", "itemId", "itemid"]).and_then(digits).map(Pack::Qq)
        }
        _ => None,
    }
}

/// 接口地址，测试时换成本机的
pub(crate) struct Hosts {
    line: String,
    qq: String,
    qq_images: String,
    bilibili: String,
    sticker_ly: String,
    seven_tv: String,
    signal: String,
    signal_catalog: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Self {
            line: "https://stickershop.line-scdn.net".into(),
            qq: "https://gxh.vip.qq.com".into(),
            qq_images: "https://i.gtimg.cn".into(),
            bilibili: "https://api.bilibili.com".into(),
            sticker_ly: "https://api.sticker.ly".into(),
            seven_tv: "https://7tv.io".into(),
            signal: "https://cdn-ca.signal.org".into(),
            signal_catalog: "https://api.signalstickers.org".into(),
        }
    }
}

struct Image {
    url: String,
    name: String,
    /// 同一张的 PNG 版，`url` 是单帧 GIF 时改用它
    still: Option<String>,
}

impl Image {
    fn new(url: &str, name: &str) -> Self {
        // 有的接口省略了协议
        let url = if url.starts_with("//") { format!("https:{url}") } else { url.to_owned() };
        Self { url, name: name.trim_matches(['[', ']', ' ']).to_owned(), still: None }
    }
}

type Listing = (String, Vec<Image>);

pub(crate) fn fetch(hosts: &Hosts, pack: &Pack, place: &Place, cancel: &AtomicBool, emit: &dyn Fn(Step)) -> Result<(), String> {
    let (title, images) = match pack {
        Pack::LineSticker(id) => line_stickers(&hosts.line, id, cancel)?,
        Pack::LineEmoji(id) => line_emoji(&hosts.line, id, cancel)?,
        Pack::Qq(id) => qq(hosts, id, cancel)?,
        Pack::Bilibili(id) => bilibili(&hosts.bilibili, id, cancel)?,
        Pack::BilibiliCards { act, lottery } => bilibili_cards(&hosts.bilibili, act, lottery.as_deref(), cancel)?,
        Pack::StickerLy(id) => sticker_ly(&hosts.sticker_ly, id, cancel)?,
        Pack::SevenTvEmote(id) => {
            let emote = json(&format!("{}/v3/emotes/{id}", hosts.seven_tv), cancel)?;
            (string(&emote["name"]), seven_tv_image(&emote).into_iter().collect())
        }
        Pack::SevenTvSet(id) => seven_tv_set(&hosts.seven_tv, id, cancel)?,
        Pack::SevenTvUser(id) => {
            let user = json(&format!("{}/v3/users/{id}", hosts.seven_tv), cancel)?;
            let active = list(&user["connections"]).find_map(|c| c["emote_set_id"].as_str());
            let set = active.or(user["emote_sets"][0]["id"].as_str()).and_then(word);
            seven_tv_set(&hosts.seven_tv, &set.ok_or_else(|| tr!("贴纸包中没有图片"))?, cancel)?
        }
        Pack::SignalCatalog(id) => {
            // 目录只能整个下载，约 1 MB
            let catalog = json(&format!("{}/v1/packs/", hosts.signal_catalog), cancel)?;
            let found = list(&catalog).find(|p| p["meta"]["id"].as_str() == Some(id));
            let key = found.and_then(|p| hex(p["meta"]["key"].as_str()?, 64)).ok_or_else(|| tr!("贴纸包不存在或已下架"))?;
            return fetch_signal(&hosts.signal, id, &key, place, cancel, emit);
        }
        Pack::Signal { id, key } => return fetch_signal(&hosts.signal, id, key, place, cancel, emit),
    };
    if images.is_empty() {
        return Err(tr!("贴纸包中没有图片"));
    }
    let client = net::Client::new(&images[0].url);
    let work = |i: usize, progress: &mut dyn FnMut(f64)| {
        let Image { url, still, .. } = &images[i];
        let (file, kind) = client.download(url, None, &place.dir, cancel, progress)?;
        if let Some(still) = still
            && std::fs::read(file.path()).is_ok_and(|d| is_single_frame_gif(&d))
            && let Ok((file, kind)) = client.download(still, None, &place.dir, cancel, &mut |_| {})
        {
            return Ok((file, extension_for(still, &kind)));
        }
        Ok((file, extension_for(url, &kind)))
    };
    in_parallel(images.len(), cancel, emit, &work, &mut |i, (file, extension)| {
        let extension = extension.ok_or_else(|| tr!("链接指向的不是图片或视频"))?;
        let name = file_name(&title, i, images.len(), &images[i].name);
        place.settle(&format!("{name}.{extension}"), |to| file.persist(to).map(drop).map_err(|e| e.error))
    })
}

/// 有的平台把静态贴纸也存成 GIF
fn is_single_frame_gif(data: &[u8]) -> bool {
    fn frames(mut data: &[u8]) -> Option<usize> {
        // 颜色表的大小写在标志字节里
        let colors = |flags: u8| if flags & 0x80 == 0 { 0 } else { 3 << ((flags & 7) + 1) };
        let skip_blocks = |mut data: &[u8]| loop {
            let (&length, rest) = data.split_first()?;
            data = rest;
            if length == 0 {
                return Some(data.len());
            }
            data = data.get(usize::from(length)..)?;
        };
        let mut count = 0;
        data = data.strip_prefix(b"GIF89a").or_else(|| data.strip_prefix(b"GIF87a"))?;
        data = data.get(7 + colors(*data.get(4)?)..)?;
        loop {
            let header = match data.first()? {
                0x21 => 2,
                0x2c => {
                    count += 1;
                    11 + colors(*data.get(9)?)
                }
                _ => return Some(count),
            };
            data = data.get(header..)?;
            data = &data[data.len() - skip_blocks(data)?..];
        }
    }
    frames(data) == Some(1)
}

/// "包名_序号_贴纸名"，不含扩展名；只有一张时不加序号
fn file_name(title: &str, index: usize, count: usize, name: &str) -> String {
    let title: String = title.trim().chars().take(30).collect();
    let title = if title.is_empty() { "sticker" } else { &title };
    if count == 1 {
        return clean_name(title);
    }
    let width = if count > 99 { 3 } else { 2 };
    let name = if name.is_empty() { String::new() } else { format!("_{name}") };
    clean_name(&format!("{title}_{:0width$}{name}", index + 1))
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// 读取接口返回的内容
fn read(client: &net::Client, url: &str, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut response = client.get(url, None, cancel)?;
    match response.status().as_u16() {
        200..=299 => response.body_mut().read_to_vec().map_err(|e| tr!("网络请求失败: {error}", error = e)),
        400 | 404 | 410 => Err(tr!("贴纸包不存在或已下架")),
        code => Err(format!("HTTP {code}")),
    }
}

fn json(url: &str, cancel: &AtomicBool) -> Result<Value, String> {
    let body = read(&net::Client::new(url), url, cancel)?;
    // 查不到时有的接口返回网页
    serde_json::from_slice(&body).map_err(|_| tr!("贴纸包不存在或已下架"))
}

// ---------------------------------------------------------------- LINE

fn line_stickers(host: &str, id: &str, cancel: &AtomicBool) -> Result<Listing, String> {
    let meta = json(&format!("{host}/stickershop/v1/product/{id}/iphone/productInfo.meta"), cancel)?;
    // 类型还有带声音的，如 ANIMATION_SOUND；整屏弹出的动图没有 @2x 版
    let file = match meta["stickerResourceType"].as_str().unwrap_or_default() {
        t if t.starts_with("ANIMATION") => "sticker_animation@2x.png",
        t if t.starts_with("POPUP") => "sticker_popup.png",
        _ => "sticker@2x.png",
    };
    let languages: &[&str] = if lang() == Lang::Zh { &["zh-Hans", "zh-Hant", "en", "ja"] } else { &["en", "ja"] };
    let title = languages.iter().find_map(|l| meta["title"][l].as_str()).unwrap_or("LINE");
    let url = |s: &Value| Some(format!("{host}/stickershop/v1/sticker/{}/iPhone/{file}", s["id"].as_u64()?));
    let images = list(&meta["stickers"]).filter_map(url).map(|u| Image::new(&u, "")).collect();
    Ok((title.to_owned(), images))
}

fn line_emoji(host: &str, id: &str, cancel: &AtomicBool) -> Result<Listing, String> {
    let base = format!("{host}/sticonshop/v1/sticon/{id}");
    let meta = json(&format!("{base}/iphone/meta.json"), cancel)?;
    let orders: Vec<&str> = list(&meta["orders"]).filter_map(Value::as_str).collect();
    let url = |n: &str, kind: &str| format!("{base}/iPhone/{n}{kind}.png");
    // 接口不说明是不是动态表情，看第一个有没有动图
    let animated = match orders.first() {
        Some(n) => {
            let first = url(n, "_animation");
            net::Client::new(&first).get(&first, None, cancel)?.status().is_success()
        }
        None => false,
    };
    let kind = if animated { "_animation" } else { "" };
    Ok((format!("LINE_{}", &id[..8]), orders.iter().map(|n| Image::new(&url(n, kind), "")).collect()))
}

// ---------------------------------------------------------------- QQ

fn qq(hosts: &Hosts, id: &str, cancel: &AtomicBool) -> Result<Listing, String> {
    let folder = &id[id.len() - 1..];
    let pack = json(&format!("{}/club/item/parcel/{folder}/{id}_android.json", hosts.qq), cancel)?;
    // 早期的表情包只有 200 像素
    let size = list(&pack["supportSize"]).filter_map(|s| s["Width"].as_u64()).max().unwrap_or(200);
    let image = |i: &Value| {
        let hash = hex(i["id"].as_str()?, 32)?;
        let base = format!("{}/club/item/parcel/item/{}/{hash}", hosts.qq_images, &hash[..2]);
        let image = Image::new(&format!("{base}/raw{size}.gif"), i["name"].as_str().unwrap_or_default());
        Some(Image { still: Some(format!("{base}/{size}x{size}.png")), ..image })
    };
    Ok((string(&pack["name"]), list(&pack["imgs"]).filter_map(image).collect()))
}

// ---------------------------------------------------------------- B 站

/// 动态表情有 webp 和 gif 两种动图，webp 的透明边缘更平滑
fn bilibili_image(name: &Value, urls: &Value) -> Option<Image> {
    let url = ["image_webp", "image_gif", "image"].iter().find_map(|k| urls[k].as_str().filter(|u| !u.is_empty()))?;
    Some(Image::new(url, name.as_str().unwrap_or_default()))
}

fn bilibili(host: &str, id: &str, cancel: &AtomicBool) -> Result<Listing, String> {
    let reply = json(&format!("{host}/x/garb/v2/user/suit/benefit?item_id={id}&part=emoji_package"), cancel)?;
    let item = &reply["data"];
    if !item["name"].is_string() {
        return Err(tr!("贴纸包不存在或已下架"));
    }
    // 收藏集的动态表情写在一段 JSON 文字里，装扮的表情在套装的部件里
    let dynamic: Value = serde_json::from_str(item["properties"]["item_emoji_list"].as_str().unwrap_or_default()).unwrap_or_default();
    let mut images: Vec<Image> = list(&dynamic).filter_map(|e| bilibili_image(&e["name"], e)).collect();
    let packs = list(&item["suit_items"]["emoji_package"]).flat_map(|p| list(&p["items"]));
    images.extend(packs.filter_map(|e| bilibili_image(&e["name"], &e["properties"])));
    if images.is_empty() {
        return Err(tr!("该装扮没有表情包"));
    }
    Ok((string(&item["name"]), images))
}

fn bilibili_cards(host: &str, act: &str, lottery: Option<&str>, cancel: &AtomicBool) -> Result<Listing, String> {
    let text = |v: &Value| v.as_str().map(str::to_owned).or_else(|| v.as_u64().map(|n| n.to_string()));
    let lotteries = match lottery {
        Some(l) => vec![l.to_owned()],
        None => {
            let basic = json(&format!("{host}/x/vas/dlc_act/act/basic?act_id={act}"), cancel)?;
            list(&basic["data"]["lottery_list"]).filter_map(|l| text(&l["lottery_id"])).collect()
        }
    };
    let mut packs: Vec<String> = Vec::new();
    for lottery in lotteries {
        let detail = json(&format!("{host}/x/vas/dlc_act/lottery_home_detail?act_id={act}&lottery_id={lottery}"), cancel)?;
        let rewards = &detail["data"]["collect_list"];
        for reward in list(&rewards["collect_infos"]).chain(list(&rewards["collect_chain"])) {
            // 2 是表情包，15 是动态表情包，其余是头像框、背景等
            let is_emoji = matches!(reward["redeem_item_type"].as_u64(), Some(2 | 15));
            if let Some(id) = text(&reward["redeem_item_id"]).and_then(|i| digits(&i))
                && is_emoji
                && !packs.contains(&id)
            {
                packs.push(id);
            }
        }
    }
    let mut all: Option<Listing> = None;
    for id in packs {
        let (title, images) = bilibili(host, &id, cancel)?;
        all.get_or_insert((title, Vec::new())).1.extend(images);
    }
    all.ok_or_else(|| tr!("该装扮没有表情包"))
}

// ---------------------------------------------------------------- sticker.ly、7TV

fn sticker_ly(host: &str, id: &str, cancel: &AtomicBool) -> Result<Listing, String> {
    let reply = json(&format!("{host}/v3.1/stickerPack/{id}"), cancel)?;
    let pack = &reply["result"];
    let Some(prefix) = pack["resourceUrlPrefix"].as_str() else { return Err(tr!("贴纸包不存在或已下架")) };
    let files = list(&pack["stickers"]).filter_map(|s| s["fileName"].as_str());
    Ok((string(&pack["name"]), files.map(|f| Image::new(&format!("{prefix}{f}"), "")).collect()))
}

fn seven_tv_set(host: &str, id: &str, cancel: &AtomicBool) -> Result<Listing, String> {
    let set = json(&format!("{host}/v3/emote-sets/{id}"), cancel)?;
    Ok((string(&set["name"]), list(&set["emotes"]).filter_map(|e| seven_tv_image(&e["data"])).collect()))
}

fn seven_tv_image(emote: &Value) -> Option<Image> {
    let files = list(&emote["host"]["files"]).filter(|f| f["name"].as_str().is_some_and(|n| n.ends_with(".webp")));
    let largest = files.max_by_key(|f| f["width"].as_u64())?;
    let url = format!("{}/{}", emote["host"]["url"].as_str()?, largest["name"].as_str()?);
    Some(Image::new(&url, emote["name"].as_str().unwrap_or_default()))
}

// ---------------------------------------------------------------- Signal

/// 贴纸包用链接里的密钥加密：由它导出的前 32 字节用来解密，后 32 字节用来校验（HKDF-SHA256）
fn signal_keys(key: &str) -> Option<[u8; 64]> {
    let key: Vec<u8> = (0..key.len()).step_by(2).filter_map(|i| u8::from_str_radix(key.get(i..i + 2)?, 16).ok()).collect();
    let hmac = |key: &[u8], parts: &[&[u8]]| {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
        parts.iter().for_each(|p| mac.update(p));
        Some(mac.finalize().into_bytes())
    };
    let seed = hmac(&[0; 32], &[&key])?;
    let first = hmac(&seed, &[b"Sticker Pack", &[1]])?;
    let second = hmac(&seed, &[&first, b"Sticker Pack", &[2]])?;
    let mut keys = [0; 64];
    keys[..32].copy_from_slice(&first);
    keys[32..].copy_from_slice(&second);
    Some(keys)
}

/// 内容依次是 16 字节初始向量、密文、32 字节校验值；校验不符时返回 None
fn signal_decrypt(data: &[u8], keys: &[u8; 64]) -> Option<Vec<u8>> {
    let (body, tag) = data.split_at_checked(data.len().checked_sub(32)?)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&keys[32..]).ok()?;
    mac.update(body);
    mac.verify_slice(tag).ok()?;
    let (iv, text) = body.split_at_checked(16)?;
    cbc::Decryptor::<aes::Aes256>::new_from_slices(&keys[..32], iv).ok()?.decrypt_padded_vec_mut::<Pkcs7>(text).ok()
}

/// 读出 protobuf 的各个字段：(编号, 数值, 内容)
fn proto_fields(mut data: &[u8]) -> Vec<(u64, u64, &[u8])> {
    fn varint(data: &mut &[u8]) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = data.split_first()?;
            *data = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    let mut next = || {
        let tag = varint(&mut data)?;
        let (value, length) = match tag & 7 {
            0 => (varint(&mut data)?, 0),
            1 => (0, 8),
            2 => (0, varint(&mut data)?),
            5 => (0, 4),
            _ => return None,
        };
        let (content, rest) = data.split_at_checked(usize::try_from(length).ok()?)?;
        data = rest;
        Some((tag >> 3, value, content))
    };
    std::iter::from_fn(&mut next).collect()
}

/// 清单里的包名和各张贴纸的编号
fn signal_manifest(data: &[u8]) -> (String, Vec<u64>) {
    let fields = proto_fields(data);
    let title = fields.iter().find(|f| f.0 == 1).map(|f| String::from_utf8_lossy(f.2).into_owned()).unwrap_or_default();
    // 编号为 0 时可能省略不写
    let id = |sticker: &[u8]| proto_fields(sticker).iter().find(|f| f.0 == 1).map_or(0, |f| f.1);
    (title, fields.iter().filter(|f| f.0 == 4).map(|f| id(f.2)).collect())
}

fn image_extension(data: &[u8]) -> Option<&'static str> {
    match data {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

fn fetch_signal(host: &str, id: &str, key: &str, place: &Place, cancel: &AtomicBool, emit: &dyn Fn(Step)) -> Result<(), String> {
    let wrong_key = || tr!("链接中的密钥不正确");
    let keys = signal_keys(key).ok_or_else(wrong_key)?;
    let client = net::Client::new(host);
    let get = |name: &str| {
        let data = read(&client, &format!("{host}/stickers/{id}/{name}"), cancel)?;
        signal_decrypt(&data, &keys).ok_or_else(wrong_key)
    };
    let (title, stickers) = signal_manifest(&get("manifest.proto")?);
    if stickers.is_empty() {
        return Err(tr!("贴纸包中没有图片"));
    }
    let title = if title.trim().is_empty() { "Signal" } else { &title };
    let count = stickers.len();
    in_parallel(count, cancel, emit, &|i, _| get(&format!("full/{}", stickers[i])), &mut |i, data: Vec<u8>| {
        let extension = image_extension(&data).ok_or_else(|| tr!("链接指向的不是图片或视频"))?;
        let name = format!("{}.{extension}", file_name(title, i, count, ""));
        place.settle(&name, |to| {
            std::fs::create_dir_all(&place.dir)?;
            let mut file = tempfile::Builder::new().prefix(net::PART).tempfile_in(&place.dir)?;
            file.write_all(&data)?;
            crate::set_shared_permissions(file.as_file())?;
            file.persist(to).map(drop).map_err(|e| e.error)
        })
    })
}

#[cfg(test)]
mod tests {
    use aes::cipher::BlockEncryptMut;

    use super::*;
    use crate::ai::fake_api::FakeApi;
    use crate::links::tests::{place, run};

    fn hosts(api: &FakeApi) -> Hosts {
        let url = || api.url.clone();
        Hosts {
            line: url(),
            qq: url(),
            qq_images: url(),
            bilibili: url(),
            sticker_ly: url(),
            seven_tv: url(),
            signal: url(),
            signal_catalog: url(),
        }
    }

    /// 下载一个包，返回得到的文件（名称, 内容）或错误
    fn get(routes: Vec<(&str, &str)>, pack: Pack) -> Result<Vec<(String, String)>, String> {
        get_raw(routes.into_iter().map(|(p, b)| (p, b.as_bytes().to_vec())).collect(), pack)
    }

    fn get_raw(routes: Vec<(&str, Vec<u8>)>, pack: Pack) -> Result<Vec<(String, String)>, String> {
        let tmp = tempfile::tempdir().unwrap();
        let api = FakeApi::start_routes(routes);
        let (outcome, files) = run(|emit| fetch(&hosts(&api), &pack, &place(tmp.path()), &AtomicBool::new(false), emit));
        // 不论成败都不留临时文件
        assert_eq!(std::fs::read_dir(tmp.path().join("links")).map_or(0, Iterator::count), files.len());
        outcome.map(|()| files)
    }

    fn files(expected: &[(&str, &str)]) -> Result<Vec<(String, String)>, String> {
        Ok(expected.iter().map(|(n, c)| ((*n).to_owned(), (*c).to_owned())).collect())
    }

    #[test]
    fn line_packs() {
        let sticker = || Pack::LineSticker("7".into());
        let meta = "/stickershop/v1/product/7/iphone/productInfo.meta";
        let still = r#"{"title":{"en":"Cat/Dog","zh-Hant":"貓"},"stickers":[{"id":11},{"id":12}]}"#;
        let got = get(
            vec![
                (meta, still),
                ("/stickershop/v1/sticker/11/iPhone/sticker@2x.png", "\u{89}PNG"),
                ("/stickershop/v1/sticker/12/iPhone/sticker@2x.png", "B"),
            ],
            sticker(),
        );
        assert_eq!(got, files(&[("貓_01.png", "\u{89}PNG"), ("貓_02.png", "B")]));
        for (kind, file) in [("ANIMATION_SOUND", "sticker_animation@2x.png"), ("POPUP", "sticker_popup.png"), ("SOUND", "sticker@2x.png")] {
            let info = format!(r#"{{"title":{{"en":"A"}},"stickerResourceType":"{kind}","stickers":[{{"id":11}}]}}"#);
            let path = format!("/stickershop/v1/sticker/11/iPhone/{file}");
            assert_eq!(get(vec![(meta, &info), (&path, "x")], sticker()), files(&[("A.png", "x")]), "{kind}");
        }
        assert_eq!(get(vec![], sticker()).unwrap_err(), "贴纸包不存在或已下架");
        assert_eq!(get(vec![(meta, r#"{"stickers":[]}"#)], sticker()).unwrap_err(), "贴纸包中没有图片");

        let emoji = || Pack::LineEmoji("5ac1bfd5040ab15980c9b435".into());
        let base = "/sticonshop/v1/sticon/5ac1bfd5040ab15980c9b435";
        let (meta, one, two) = (format!("{base}/iphone/meta.json"), format!("{base}/iPhone/001.png"), format!("{base}/iPhone/002.png"));
        let info = r#"{"orders":["001","002"]}"#;
        let got = get(vec![(&meta, info), (&one, "a"), (&two, "b")], emoji());
        assert_eq!(got, files(&[("LINE_5ac1bfd5_01.png", "a"), ("LINE_5ac1bfd5_02.png", "b")]));
        let (one, two) = (format!("{base}/iPhone/001_animation.png"), format!("{base}/iPhone/002_animation.png"));
        assert_eq!(get(vec![(&meta, info), (&one, "a"), (&two, "b")], emoji()).unwrap().len(), 2);
    }

    #[test]
    fn qq_packs() {
        let (a, b) = ("ab".repeat(16), "cd".repeat(16));
        let info = |size: &str| format!(r#"{{"name":"熊","imgs":[{{"id":"{a}","name":"加油"}},{{"id":"{b}","name":"a?"}}]{size}}}"#);
        let meta = "/club/item/parcel/7/237_android.json";
        for (size, width) in [(r#","supportSize":[{"Height":200,"Width":200},{"Height":300,"Width":300}]"#, 300), ("", 200)] {
            let path = |hash: &str| format!("/club/item/parcel/item/{}/{hash}/raw{width}.gif", &hash[..2]);
            let got = get(vec![(meta, &info(size)), (&path(&a), "1"), (&path(&b), "2")], Pack::Qq("237".into()));
            assert_eq!(got, files(&[("熊_01_加油.gif", "1"), ("熊_02_a_.gif", "2")]));
        }

        // 单帧的换成 PNG，没有 PNG 时仍用原来的
        let still = String::from_utf8(gif(1)).unwrap();
        let path = |hash: &str, file: &str| format!("/club/item/parcel/item/{}/{hash}/{file}", &hash[..2]);
        let (one, two, png) = (path(&a, "raw200.gif"), path(&b, "raw200.gif"), path(&a, "200x200.png"));
        let got = get(vec![(meta, &info("")), (&one, &still), (&two, &still), (&png, "P")], Pack::Qq("237".into()));
        assert_eq!(got, files(&[("熊_01_加油.png", "P"), ("熊_02_a_.gif", &still)]));
    }

    /// 1×1 的 GIF：文件头、两色颜色表、循环说明，然后是各帧
    fn gif(frames: usize) -> Vec<u8> {
        let mut data = b"GIF89a\x01\0\x01\0".to_vec();
        // 标志字节 0x80 会让内容不是合法的 UTF-8，这里不写颜色表
        data.extend(b"\0\0\0\x21\x03\x02hi\0");
        for _ in 0..frames {
            data.extend(b"\x21\x03\x01x\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x4c\x01\0");
        }
        data.push(0x3b);
        data
    }

    #[test]
    fn single_frame_gifs() {
        assert!(is_single_frame_gif(&gif(1)));
        assert!(!is_single_frame_gif(&gif(2)));
        assert!(!is_single_frame_gif(&gif(0)));
        // 带颜色表的
        let mut colored = gif(1);
        colored[10] = 0x80;
        colored.splice(13..13, [0; 6]);
        assert!(is_single_frame_gif(&colored));
        for end in 0..colored.len() - 1 {
            assert!(!is_single_frame_gif(&colored[..end]), "{end}");
        }
        assert!(!is_single_frame_gif(b"\x89PNG"));
    }

    #[test]
    fn bilibili_packs() {
        let benefit = |id: &str| format!("/x/garb/v2/user/suit/benefit?item_id={id}&part=emoji_package");
        let suit = r#"{"data":{"name":"娅","suit_items":{"card":[{"items":[]}],"emoji_package":[{"items":[
            {"name":"[娅_才女]","properties":{"image":"{self}/a.png"}},{"name":"[娅_贴贴]","properties":{"image":"{self}/b.png"}}]}]}}}"#;
        let got = get(vec![(&benefit("5"), suit), ("/a.png", "A"), ("/b.png", "B")], Pack::Bilibili("5".into()));
        assert_eq!(got, files(&[("娅_01_娅_才女.png", "A"), ("娅_02_娅_贴贴.png", "B")]));

        let dynamic = r#"{"data":{"name":"动","properties":{"item_emoji_list":"[{\"name\":\"下棋\",\"image_webp\":\"{self}/w.webp\",\"image\":\"{self}/w.png\"}]"}}}"#;
        let detail = r#"{"data":{"collect_list":{"collect_infos":[{"redeem_item_type":3,"redeem_item_id":"8"}],
            "collect_chain":[{"redeem_item_type":15,"redeem_item_id":"9"},{"redeem_item_type":15,"redeem_item_id":"9"}]}}}"#;
        let detail_path = "/x/vas/dlc_act/lottery_home_detail?act_id=1&lottery_id=2";
        let basic = ("/x/vas/dlc_act/act/basic?act_id=1", r#"{"data":{"lottery_list":[{"lottery_id":2}]}}"#);
        let nine = benefit("9");
        let routes = || vec![basic, (detail_path, detail), (nine.as_str(), dynamic), ("/w.webp", "W")];
        for lottery in [Some("2".to_owned()), None] {
            assert_eq!(get(routes(), Pack::BilibiliCards { act: "1".into(), lottery }), files(&[("动.webp", "W")]));
        }
        let none = r#"{"data":{"name":"x","properties":{},"suit_items":null}}"#;
        assert_eq!(get(vec![(&benefit("5"), none)], Pack::Bilibili("5".into())).unwrap_err(), "该装扮没有表情包");
        assert_eq!(get(vec![(&benefit("5"), r#"{"data":null}"#)], Pack::Bilibili("5".into())).unwrap_err(), "贴纸包不存在或已下架");
    }

    #[test]
    fn other_packs() {
        let pack = r#"{"result":{"name":"Meme","resourceUrlPrefix":"{self}/p/","stickers":[{"fileName":"1.png"},{"fileName":"2.webp"}]}}"#;
        let routes = vec![("/v3.1/stickerPack/AB1", pack), ("/p/1.png", "1"), ("/p/2.webp", "2")];
        assert_eq!(get(routes, Pack::StickerLy("AB1".into())), files(&[("Meme_01.png", "1"), ("Meme_02.webp", "2")]));
        assert_eq!(get(vec![("/v3.1/stickerPack/AB1", "{}")], Pack::StickerLy("AB1".into())).unwrap_err(), "贴纸包不存在或已下架");

        let emote = r#"{"name":"Steer","host":{"url":"{self}/e","files":[{"name":"1x.webp","width":32},{"name":"4x.webp","width":128},{"name":"4x.avif","width":128}]}}"#;
        let set = format!(r#"{{"name":"S","emotes":[{{"name":"x","data":{emote}}},{{"name":"y","data":{emote}}}]}}"#);
        let one = get(vec![("/v3/emotes/01A", emote), ("/e/4x.webp", "w")], Pack::SevenTvEmote("01A".into()));
        assert_eq!(one, files(&[("Steer.webp", "w")]));
        let all = get(vec![("/v3/emote-sets/01B", &set), ("/e/4x.webp", "w")], Pack::SevenTvSet("01B".into()));
        assert_eq!(all, files(&[("S_01_Steer.webp", "w"), ("S_02_Steer.webp", "w")]));
        // 用户页：优先取直播平台上正在使用的合集
        let active = r#"{"connections":[{"emote_set_id":null},{"emote_set_id":"01B"}],"emote_sets":[{"id":"01X"}]}"#;
        for user in [active, r#"{"emote_sets":[{"id":"01B"}]}"#] {
            let routes = vec![("/v3/users/01U", user), ("/v3/emote-sets/01B", &set), ("/e/4x.webp", "w")];
            assert_eq!(get(routes, Pack::SevenTvUser("01U".into())), all);
        }
        assert_eq!(get(vec![("/v3/users/01U", "{}")], Pack::SevenTvUser("01U".into())).unwrap_err(), "贴纸包中没有图片");
        assert_eq!(Image::new("//cdn.7tv.app/a", "").url, "https://cdn.7tv.app/a");
    }

    #[test]
    fn signal_packs() {
        let key = "17e971c134035622781d2ee249e6473b774583750b68c11bb82b7509c68b6dfd";
        let keys = signal_keys(key).unwrap();
        let encrypt = |text: &[u8]| {
            let iv = [7; 16];
            let cipher = cbc::Encryptor::<aes::Aes256>::new_from_slices(&keys[..32], &iv).unwrap();
            let mut data = [&iv[..], &cipher.encrypt_padded_vec_mut::<Pkcs7>(text)].concat();
            let mut mac = Hmac::<Sha256>::new_from_slice(&keys[32..]).unwrap();
            mac.update(&data);
            data.extend(mac.finalize().into_bytes());
            data
        };
        // 包名 "Zoz"、作者、封面，然后是编号省略的 0 号和 1 号贴纸
        let manifest = b"\x0a\x03Zoz\x12\x01a\x1a\x02\x08\x00\x22\x03\x12\x01x\x22\x02\x08\x01";
        assert_eq!(signal_manifest(manifest), ("Zoz".to_owned(), vec![0, 1]));
        assert!(proto_fields(b"\x0a\xff\xff\xff\xff\x0f").is_empty());
        let webp = b"RIFF\0\0\0\0WEBP";
        let routes = || {
            vec![
                ("/stickers/aa/manifest.proto", encrypt(manifest)),
                ("/stickers/aa/full/0", encrypt(webp)),
                ("/stickers/aa/full/1", encrypt(b"\x89PNG")),
            ]
        };
        let pack = |key: &str| Pack::Signal { id: "aa".into(), key: key.into() };
        let names: Vec<String> = get_raw(routes(), pack(key)).unwrap().into_iter().map(|f| f.0).collect();
        assert_eq!(names, ["Zoz_01.webp", "Zoz_02.png"]);
        assert_eq!(get_raw(routes(), pack(&"0".repeat(64))).unwrap_err(), "链接中的密钥不正确");
        assert_eq!(signal_decrypt(b"short", &keys), None);

        // 目录网站的链接不含密钥
        let catalog = format!(r#"[{{"meta":{{"id":"bb","key":"x"}}}},{{"meta":{{"id":"aa","key":"{key}"}}}}]"#);
        let mut routes = routes();
        routes.push(("/v1/packs/", catalog.into_bytes()));
        assert_eq!(get_raw(routes.clone(), Pack::SignalCatalog("aa".into())).unwrap().len(), 2);
        for missing in ["bb", "cc"] {
            assert_eq!(get_raw(routes.clone(), Pack::SignalCatalog(missing.into())).unwrap_err(), "贴纸包不存在或已下架");
        }
    }

    #[test]
    fn file_names() {
        assert_eq!(file_name(" 猫/狗 ", 0, 1, "x"), "猫_狗");
        assert_eq!(file_name("", 4, 100, ""), "sticker_005");
        assert_eq!(file_name(&"长".repeat(99), 1, 40, "a"), format!("{}_02_a", "长".repeat(30)));
    }
}
