use std::sync::Arc;
use std::collections::HashMap;
use tokio::sync::RwLock;
use serde::{Deserialize, Serialize};
use std::fs;
use lazy_static::lazy_static;
use whatsapp_rust::bot::{Bot, MessageContext};
use whatsapp_rust::store::SqliteStore;
use whatsapp_rust_tokio_transport::TokioWebSocketTransportFactory;
use whatsapp_rust_ureq_http_client::UreqHttpClient;
use wacore::types::events::Event;
use wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::pair_code::PairCodeOptions;
use wacore::download::MediaType;
use serde_json::Value;

#[derive(Serialize, Deserialize, Clone, Default)]
struct GroupSettings {
    antilink: bool,
    antispam: bool,
    antimedia: bool,
    antibadword: bool,
}

lazy_static! {
    static ref GROUP_SETTINGS: RwLock<HashMap<String, GroupSettings>> = RwLock::new(load_settings());
}

fn load_settings() -> HashMap<String, GroupSettings> {
    if let Ok(data) = fs::read_to_string("group_settings.json") {
        if let Ok(settings) = serde_json::from_str(&data) {
            return settings;
        }
    }
    HashMap::new()
}

async fn save_settings(settings: &HashMap<String, GroupSettings>) {
    if let Ok(data) = serde_json::to_string_pretty(settings) {
        let _ = fs::write("group_settings.json", data);
    }
}

fn parse_arg(args: &[String], long: &str, short: &str) -> Option<String> {
    let long_prefix = format!("{}=", long);
    let mut iter = args.iter().skip(1); // Skip program name
    while let Some(arg) = iter.next() {
        if arg == long || arg == short {
            return iter.next().cloned();
        }
        if let Some(value) = arg.strip_prefix(&long_prefix) {
            return Some(value.to_string());
        }
    }
    None
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("Démarrage de REN-RUST (High Performance)...");

    let args: Vec<String> = std::env::args().collect();
    let phone_number = parse_arg(&args, "--phone", "-p").unwrap_or_else(|| "237650471093".to_string());

    // Initialize the SQLite backend for session management
    let backend = Arc::new(SqliteStore::new("session.db").await?);
    
    let mut builder = Bot::builder()
        .with_backend(backend)
        .with_transport_factory(TokioWebSocketTransportFactory::new())
        .with_http_client(UreqHttpClient::new())
        .with_pair_code(PairCodeOptions {
            phone_number,
            custom_code: None,
            ..Default::default()
        });

    let mut bot = builder
        .on_event(|event, client| async move {
            match event {
                Event::PairingQrCode { .. } => {
                    // Ignore QR code when using pair code
                }
                Event::PairingCode { code, .. } => {
                    println!("========================================");
                    println!("🔗 NOUVEAU CODE DE JUMELAGE : {}", code);
                    println!("========================================");
                }
                Event::Message(msg, info) => {
                    println!("📩 Nouveau message de {:?}: {:?}", info.source.sender, msg);
                    
                    let ctx = MessageContext {
                        message: msg,
                        info,
                        client,
                    };

                    let is_group = ctx.info.source.is_group;
                    let is_from_me = ctx.info.source.is_from_me;
                    let original_sender = ctx.info.source.sender.clone();
                    let chat_id = ctx.info.source.chat.to_string();
                    let msg_id = ctx.info.id.clone();

                    if is_group && !is_from_me {
                        let mut is_admin = false;
                        if let Ok(metadata) = ctx.client.groups().get_metadata(&ctx.info.source.chat).await {
                            if let Some(participant) = metadata.participants.iter().find(|p| p.jid == ctx.info.source.sender) {
                                is_admin = participant.is_admin;
                            }
                        }

                        if !is_admin {
                            let settings = GROUP_SETTINGS.read().await.get(&chat_id).cloned().unwrap_or_default();
                            let mut should_delete = false;
                            let mut warning_msg = String::new();

                            let base_msg = ctx.message.get_base_message();
                            if settings.antimedia && (base_msg.image_message.is_some() || base_msg.video_message.is_some() || base_msg.document_message.is_some() || base_msg.sticker_message.is_some()) {
                                should_delete = true;
                                warning_msg = "> *ANTIMEDIA* : 🚨 Les médias sont interdits ici !".to_string();
                            }

                            if !should_delete {
                                if let Some(text) = ctx.message.text_content() {
                                    let text_lower = text.to_lowercase();
                                    
                                    if settings.antilink && text_lower.contains("chat.whatsapp.com") {
                                        should_delete = true;
                                        warning_msg = "> *ANTILINK* : 🚨 Lien interdit détecté !".to_string();
                                    } else if settings.antispam && text.len() > 3000 {
                                        should_delete = true;
                                        warning_msg = "> *ANTISPAM* : 🚨 Message trop long !".to_string();
                                    } else if settings.antibadword && (text_lower.contains("putain") || text_lower.contains("merde") || text_lower.contains("connard")) {
                                        should_delete = true;
                                        warning_msg = "> *ANTI-BADWORD* : 🚨 Langage inapproprié !".to_string();
                                    }
                                }
                            }

                            if should_delete {
                                println!("🚨 Protection déclenchée dans le groupe: {}", chat_id);
                                let revoke_type = whatsapp_rust::send::RevokeType::Admin { 
                                    original_sender: original_sender.clone() 
                                };

                                if let Err(e) = ctx.revoke_message(msg_id.clone(), revoke_type).await {
                                    eprintln!("❌ Erreur suppression message: {}", e);
                                } else {
                                    let warning = wa::Message {
                                        conversation: Some(warning_msg),
                                        ..Default::default()
                                    };
                                    let _ = ctx.send_message(warning).await;
                                }
                                return; 
                            }
                        }
                    }

                    // --- COMMANDES ---
                    if let Some(text) = ctx.message.text_content() {
                        let text_trim = text.trim();
                        let parts: Vec<&str> = text_trim.split_whitespace().collect();

                        // Commandes de Configuration (Groupes)
                        if is_group && parts.len() >= 2 && (parts[0] == ".antilink" || parts[0] == ".antispam" || parts[0] == ".antimedia" || parts[0] == ".antibadword") {
                            let mut is_admin = is_from_me;
                            if !is_admin {
                                if let Ok(metadata) = ctx.client.groups().get_metadata(&ctx.info.source.chat).await {
                                    if let Some(participant) = metadata.participants.iter().find(|p| p.jid == ctx.info.source.sender) {
                                        is_admin = participant.is_admin;
                                    }
                                }
                            }

                            if is_admin {
                                let setting_name = parts[0].trim_start_matches('.');
                                let value = parts[1].to_lowercase() == "on";
                                
                                {
                                    let mut settings_map = GROUP_SETTINGS.write().await;
                                    let entry = settings_map.entry(chat_id.clone()).or_default();
                                    
                                    match setting_name {
                                        "antilink" => entry.antilink = value,
                                        "antispam" => entry.antispam = value,
                                        "antimedia" => entry.antimedia = value,
                                        "antibadword" => entry.antibadword = value,
                                        _ => {}
                                    }
                                    
                                    save_settings(&settings_map).await;
                                }

                                let reply_message = wa::Message {
                                    conversation: Some(format!("> *{}* : {}", setting_name.to_uppercase(), if value { "on" } else { "off" })),
                                    ..Default::default()
                                };
                                let _ = ctx.send_message(reply_message).await;
                                return;
                            } else {
                                let reply_message = wa::Message {
                                    conversation: Some("> *ERREUR* : Réservé aux administrateurs.".to_string()),
                                    ..Default::default()
                                };
                                let _ = ctx.send_message(reply_message).await;
                                return;
                            }
                        }

                        if text_trim == ".ping" {
                            let reply_message = wa::Message {
                                conversation: Some("🏓 Pong depuis Rust ! (0 latence)".to_string()),
                                ..Default::default()
                            };

                            if let Err(e) = ctx.send_message(reply_message).await {
                                eprintln!("Erreur lors de l'envoi du pong: {}", e);
                            } else {
                                println!("✅ Pong envoyé !");
                            }
                        } else if text.trim() == ".menu" {
                            println!("Affichage du menu...");
                            let menu_text = "> *REN-RUST MENU*\n\n➠ .ping\n➠ .menu\n➠ .play <titre>\n➠ .tiktok <url>";
                            let img_url = "https://i.postimg.cc/mDhT0csk/5d815d55908eafd04d29d88e5146a0f9.jpg";
                            
                            if let Ok(resp) = reqwest::get(img_url).await {
                                if let Ok(bytes) = resp.bytes().await {
                                    if let Ok(upload_resp) = ctx.client.upload(bytes.to_vec(), MediaType::Image).await {
                                        let img_msg = wa::Message {
                                            image_message: Some(Box::new(wa::message::ImageMessage {
                                                url: Some(upload_resp.url),
                                                direct_path: Some(upload_resp.direct_path),
                                                media_key: Some(upload_resp.media_key),
                                                file_enc_sha256: Some(upload_resp.file_enc_sha256),
                                                file_sha256: Some(upload_resp.file_sha256),
                                                file_length: Some(upload_resp.file_length),
                                                mimetype: Some("image/jpeg".to_string()),
                                                caption: Some(menu_text.to_string()),
                                                ..Default::default()
                                            })),
                                            ..Default::default()
                                        };
                                        let _ = ctx.send_message(img_msg).await;
                                    }
                                }
                            }
                        } else if text.starts_with(".play ") {
                            let query = text.trim_start_matches(".play ").trim();
                            println!("Recherche play : {}", query);
                            
                            let search_url = format!("https://api.giftedtech.co.ke/api/search/yts?apikey=gifted&query={}", urlencoding::encode(query));
                            if let Ok(search_resp) = reqwest::get(&search_url).await {
                                if let Ok(json) = search_resp.json::<Value>().await {
                                    if let Some(video_url) = json["results"][0]["url"].as_str() {
                                        let title = json["results"][0]["title"].as_str().unwrap_or("Audio");
                                        let notify_msg = wa::Message { conversation: Some(format!("> *TÉLÉCHARGEMENT* : {}", title)), ..Default::default() };
                                        let _ = ctx.send_message(notify_msg).await;

                                        let dl_url = format!("https://apis.davidcyril.name.ng/download/ytmp3?url={}", urlencoding::encode(video_url));
                                        if let Ok(dl_resp) = reqwest::get(&dl_url).await {
                                            if let Ok(dl_json) = dl_resp.json::<Value>().await {
                                                if let Some(audio_url) = dl_json["result"]["download_url"].as_str() {
                                                    if let Ok(audio_bytes_resp) = reqwest::get(audio_url).await {
                                                        if let Ok(audio_bytes) = audio_bytes_resp.bytes().await {
                                                            if let Ok(upload_resp) = ctx.client.upload(audio_bytes.to_vec(), MediaType::Audio).await {
                                                                let audio_msg = wa::Message {
                                                                    audio_message: Some(Box::new(wa::message::AudioMessage {
                                                                        url: Some(upload_resp.url),
                                                                        direct_path: Some(upload_resp.direct_path),
                                                                        media_key: Some(upload_resp.media_key),
                                                                        file_enc_sha256: Some(upload_resp.file_enc_sha256),
                                                                        file_sha256: Some(upload_resp.file_sha256),
                                                                        file_length: Some(upload_resp.file_length),
                                                                        mimetype: Some("audio/mpeg".to_string()),
                                                                        ptt: Some(false),
                                                                        ..Default::default()
                                                                    })),
                                                                    ..Default::default()
                                                                };
                                                                let _ = ctx.send_message(audio_msg).await;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        let _ = ctx.send_message(wa::Message { conversation: Some("> *ERREUR* : Aucun résultat.".to_string()), ..Default::default() }).await;
                                    }
                                }
                            }
                        } else if text.starts_with(".tiktok ") {
                            let url = text.trim_start_matches(".tiktok ").trim();
                            println!("Téléchargement tiktok : {}", url);
                            
                            let client_req = reqwest::Client::new();
                            if let Ok(resp) = client_req.post("https://www.tikwm.com/api/").form(&[("url", url)]).send().await {
                                if let Ok(json) = resp.json::<Value>().await {
                                    if let Some(video_url) = json["data"]["play"].as_str() {
                                        let title = json["data"]["title"].as_str().unwrap_or("TikTok Video");
                                        let notify_msg = wa::Message { conversation: Some(format!("> *TIKTOK DOWNLOAD*\n> {}", title)), ..Default::default() };
                                        let _ = ctx.send_message(notify_msg).await;
                                        
                                        if let Ok(vid_resp) = reqwest::get(video_url).await {
                                            if let Ok(vid_bytes) = vid_resp.bytes().await {
                                                if let Ok(upload_resp) = ctx.client.upload(vid_bytes.to_vec(), MediaType::Video).await {
                                                    let vid_msg = wa::Message {
                                                        video_message: Some(Box::new(wa::message::VideoMessage {
                                                            url: Some(upload_resp.url),
                                                            direct_path: Some(upload_resp.direct_path),
                                                            media_key: Some(upload_resp.media_key),
                                                            file_enc_sha256: Some(upload_resp.file_enc_sha256),
                                                            file_sha256: Some(upload_resp.file_sha256),
                                                            file_length: Some(upload_resp.file_length),
                                                            mimetype: Some("video/mp4".to_string()),
                                                            caption: Some(format!("> *TIKTOK DOWNLOAD*\n> {}", title)),
                                                            ..Default::default()
                                                        })),
                                                        ..Default::default()
                                                    };
                                                    let _ = ctx.send_message(vid_msg).await;
                                                }
                                            }
                                        }
                                    } else {
                                         let _ = ctx.send_message(wa::Message { conversation: Some("> *ERREUR* : Lien invalide ou introuvable.".to_string()), ..Default::default() }).await;
                                    }
                                }
                            }
                        }
                    }
                }
                Event::Connected(_) => println!("✅ Connecté à WhatsApp !"),
                Event::Disconnected(reason) => println!("❌ Déconnecté: {:?}", reason),
                _ => {}
            }
        })
        .build()
        .await?;

    // Run the bot
    bot.run().await?.await?;

    Ok(())
}
