use anyhow::{Result, anyhow};
use ort::{session::Session, value::TensorRef};
use tokenizers::Tokenizer;
fn cpu_options(
    rt: &ort::environment::Environment,
    n: usize,
) -> ort::Result<ort::session::builder::SessionBuilder> {
    Ok(Session::builder(rt)?
        .with_intra_threads(n)?
        .with_inter_threads(1)?
        .with_intra_op_spinning(false)?)
}
fn cpu(rt: &ort::environment::Environment, path: &str, n: usize) -> Result<Session> {
    let mut b = cpu_options(rt, n)?;
    Ok(b.commit_from_file(path)?)
}
pub struct Vad(Session);
impl Vad {
    pub fn load(rt: &ort::environment::Environment) -> Result<Self> {
        Ok(Self(cpu(rt, "voice/silero_vad.onnx", 1)?))
    }
    pub fn evidence(&mut self, s: &[f32]) -> Result<u8> {
        let mut x = vec![0f32; 64 + s.len().next_multiple_of(512) + 1024];
        x[64..64 + s.len()].copy_from_slice(s);
        let mut state = [0f32; 256];
        let mut scores = Vec::new();
        for chunk in x.windows(576).step_by(512) {
            let out = self.0.run(ort::inputs![
                "input"=>TensorRef::from_array_view(([1,576],chunk))?,
                "state"=>TensorRef::from_array_view(([2,1,128],&state[..]))?,
                "sr"=>TensorRef::from_array_view(([] as [usize;0],&[16000i64][..]))?
            ])?;
            scores.push(out[0].try_extract_tensor::<f32>()?.1[0]);
            state.copy_from_slice(out[1].try_extract_tensor::<f32>()?.1);
            if scores.len() >= 8 && scores.iter().rev().take(6).all(|&v| v > 0.87) {
                return Ok(2);
            }
        }
        let high = |k, t| {
            scores
                .windows(k)
                .any(|w| w.iter().sum::<f32>() > t * k as f32)
        };
        Ok(if scores.len() < 5 {
            0
        } else if high(5, 0.84) && scores.iter().any(|&v| v > 0.93) {
            2
        } else {
            high(4, 0.58) as u8
        })
    }
}
pub struct Judge {
    model: Session,
    tok: Tokenizer,
    examples: Vec<(usize, Vec<f32>)>,
}
impl Judge {
    pub fn load(rt: &ort::environment::Environment) -> Result<Self> {
        let mut j = Self {
            model: cpu(rt, "intent/model_qint8_avx512_vnni.onnx", 2)?,
            tok: Tokenizer::from_file("intent/tokenizer.json").map_err(|e| anyhow!("{e}"))?,
            examples: Vec::new(),
        };
        for (i, group) in include_str!("examples.txt").lines().enumerate() {
            for phrase in group.split('|') {
                let v = j.embed(phrase)?;
                j.examples.push((i, v));
            }
        }
        Ok(j)
    }
    fn embed(&mut self, text: &str) -> Result<Vec<f32>> {
        let ids: Vec<i64> = self
            .tok
            .encode(text, true)
            .map_err(|_| anyhow!("intent tokenizer"))?
            .get_ids()
            .iter()
            .copied()
            .filter(|&n| n != 0)
            .map(i64::from)
            .collect();
        let shape = [1, ids.len()];
        let ones = vec![1i64; ids.len()];
        let zeros = vec![0i64; ids.len()];
        let out = self.model.run(ort::inputs![
            "input_ids"=>TensorRef::from_array_view((shape,&ids[..]))?,
            "attention_mask"=>TensorRef::from_array_view((shape,&ones[..]))?,
            "token_type_ids"=>TensorRef::from_array_view((shape,&zeros[..]))?
        ])?;
        let (_, data) = out[0].try_extract_tensor::<f32>()?;
        let mut v = vec![0f32; data.len() / ids.len()];
        for chunk in data.chunks_exact(v.len()) {
            for (x, y) in v.iter_mut().zip(chunk) {
                *x += y
            }
        }
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-10);
        for x in &mut v {
            *x /= norm
        }
        Ok(v)
    }
    pub fn approve(&mut self, text: &str, kind: usize) -> bool {
        let Ok(v) = self.embed(text) else {
            return false;
        };
        let mut scores = [-1f32; 3];
        for (k, y) in &self.examples {
            scores[*k] = scores[*k].max(v.iter().zip(y).map(|(a, b)| a * b).sum());
        }
        let (min, margin) = if kind == 0 {
            (0.54, -0.10)
        } else {
            (0.65, 0.005)
        };
        scores[kind] >= min && scores[kind] - scores[2] >= margin
    }
}
